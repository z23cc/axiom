//! Joins the modules of a workspace into one, in which every name has one meaning.
//!
//! Each reference is resolved once, in the module that has it: to a local variable or a type
//! parameter, to an item of the module, or to an item of a module that it imports. What remains is
//! the name of something built in, or an error for the checker.
//!
//! The joined module identifies an item by its name alone. So every item of an imported module gets
//! the name `<module>__<item>`, whatever the other modules define. Only the items of the entry
//! module keep their names, and those of the library modules that the compiler itself refers to.
//! An item of the entry module gets its long name, too, if another module means something else by
//! the short one. If a name is taken, also by the function of a method, the item gets a number.
//! Only a table never gets another name, because its name can be in a database.

use crate::ast::*;
use crate::lexer::{Token, TokenKind, tokenize};
use crate::parser::arrays;
use crate::verify::builtins;
use crate::verify::check::BUILT_IN;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

type SourceFile = (PathBuf, String, Module);
type Files = BTreeMap<String, SourceFile>;

/// Whether no other module may use the item `name` of `m`, because it has no `pub`.
pub fn is_private(m: &Module, name: &str) -> bool {
    m.private_symbols.contains(name)
}

pub fn merge_namespaced_modules(entry: &str, files: &Files) -> Module {
    merge_namespaced_modules_with_aliases(entry, files, &BTreeMap::new())
}

pub fn merge_namespaced_modules_with_aliases(
    entry: &str,
    files: &Files,
    import_aliases: &BTreeMap<(String, String), String>,
) -> Module {
    merge_files(entry, files, import_aliases, None).0
}

pub fn merge_files<F: std::borrow::Borrow<SourceFile>>(
    entry: &str,
    files: &BTreeMap<String, F>,
    import_aliases: &BTreeMap<(String, String), String>,
    previous: Option<&crate::frontend::workspace::SharedWorkspace>,
) -> (Module, bool) {
    let mut program = Program::new(entry, files, import_aliases);
    let modules: Vec<&String> = files
        .keys()
        .filter(|name| *name != entry)
        .chain(files.keys().filter(|name| *name == entry))
        .collect();
    let join = |program: &Program, reuse: Option<&crate::frontend::workspace::SharedWorkspace>| {
        let mut items = Vec::new();
        let mut reserved = BTreeSet::new();
        let mut violations = Vec::new();
        for name in &modules {
            let file = files[*name].borrow();
            if let Some(old) = reuse
                && std::ptr::eq(old.files[*name].as_ref(), file)
            {
                // The module order and item counts were checked before linking.
                let start = items.len();
                items.extend_from_slice(&old.merged.items[start..start + file.2.items.len()]);
                continue;
            }
            let mut resolver = Resolver::new(program, name, import_aliases);
            for item in &file.2.items {
                items.push(resolver.resolved(item));
            }
            violations.append(&mut resolver.violations);
            if *name != entry {
                reserved.append(&mut resolver.reserved);
            }
        }
        (items, reserved, violations)
    };
    let (mut items, reserved, mut visibility_violations) = join(&program, previous);
    // The library and the entry module can each have their own `Option`. One of the entry module
    // that can replace the other one keeps its name.
    let own_enums = |reserved: &mut BTreeSet<String>, items: &[Item]| {
        for name in ["Option", "Result"] {
            let is_type = |item: &&Item| matches!(item, Item::Struct(_) | Item::Typestate(_));
            let own = program.definitions[entry].get(name).copied();
            if own.filter(is_type).is_none() {
                continue;
            }
            let source = &files[entry].borrow().2;
            if crate::stdlib::replaces_library_enum(source, name) {
                reserved.remove(name);
            } else if !crate::stdlib::has_short_forms(source, name)
                && crate::stdlib::needs_library_enum(items, name)
            {
                reserved.insert(name.into());
            }
        }
    };
    let mut reserved = reserved;
    own_enums(&mut reserved, &items);
    let collision = reserved.iter().any(|name| program.has(entry, name));
    if collision {
        // A changed importer can force entry names to move. Recollect all
        // reservations, including those from the modules skipped above.
        let reserved = if previous.is_some() {
            let (items, mut reserved, _) = join(&program, None);
            own_enums(&mut reserved, &items);
            reserved
        } else {
            reserved
        };
        program.name_items(&reserved);
        (items, _, visibility_violations) = join(&program, None);
    }

    (
        Module {
            name: entry.to_string(),
            imports: Vec::new(),
            items,
            public_symbols: BTreeSet::new(),
            private_symbols: BTreeSet::new(),
            pure_modules: files
                .values()
                .flat_map(|file| file.borrow().2.pure_modules.iter().cloned())
                .collect(),
            visibility_violations,
        },
        !collision,
    )
}

/// What the names in the modules of a workspace refer to.
pub struct Names<'a> {
    program: Program<'a>,
    aliases: &'a BTreeMap<(String, String), String>,
}

impl<'a> Names<'a> {
    pub fn new(
        entry: &'a str,
        files: &'a Files,
        aliases: &'a BTreeMap<(String, String), String>,
    ) -> Self {
        Self::from_files(entry, files, aliases)
    }

    pub fn from_files<F: std::borrow::Borrow<SourceFile>>(
        entry: &'a str,
        files: &'a BTreeMap<String, F>,
        aliases: &'a BTreeMap<(String, String), String>,
    ) -> Self {
        Self {
            program: Program::new(entry, files, aliases),
            aliases,
        }
    }

    /// Whether `base` is an enum without type parameters in `module` that has this state.
    pub fn has_state(&self, module: &str, base: &str, state: &str) -> bool {
        let module = self.program.files.get_key_value(module);
        module.is_some_and(|(module, _)| {
            Resolver::new(&self.program, module, self.aliases).is_state(base, state)
        })
    }

    /// The module with the item that `text`, such as `f` or `lib::f`, refers to in `module`. A
    /// variable or a type parameter of the same name is up to the caller.
    pub fn owner(&self, module: &str, text: &str) -> Option<&'a str> {
        let (module, _) = self.program.files.get_key_value(module)?;
        let mut resolver = Resolver::new(&self.program, module, self.aliases);
        let (owner, _) = resolver.find(text)?;
        let mut problems = resolver.violations.iter().map(|v| &v.problem);
        let clear = problems.all(|p| *p == NameProblem::Private);
        let (owner, _) = clear.then(|| self.program.files.get_key_value(owner))??;
        Some(owner)
    }
}

pub fn item_name(item: &Item) -> Option<&str> {
    match item {
        Item::Struct(s) => Some(&s.name),
        Item::Table(t) => Some(&t.name),
        Item::Typestate(ts) => Some(&ts.name),
        Item::Effect(ef) => Some(&ef.name),
        Item::Fn(f) => Some(&f.name),
        Item::ExternFn(ef) => Some(&ef.name),
        Item::TypeAlias(td) => Some(&td.name),
        Item::Trait(tr) => Some(&tr.name),
        Item::Test(_) | Item::Impl(_) => None,
    }
}

fn type_params(item: &Item) -> &[String] {
    match item {
        Item::Struct(s) => &s.type_params,
        Item::Typestate(ts) => &ts.type_params,
        Item::Fn(f) => &f.type_params,
        _ => &[],
    }
}

/// The type of an impl without its type arguments.
pub fn base_type(target: &str) -> &str {
    target.split('<').next().unwrap_or(target)
}

/// Where `name` is in the result type of the function at `start`. The tree has no places of types.
fn place_in_result(source: &str, start: Span, name: &str) -> Option<Span> {
    let text = source.get(start.start..)?;
    let end = text.find(['{', ';']).unwrap_or(text.len());
    let tokens = tokenize(&text[..end]).ok()?;
    let mut depth = 0;
    let arrow = tokens.iter().position(|token| {
        match token.kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => depth -= 1,
            _ => {}
        }
        depth == 0 && token.kind == TokenKind::Arrow
    })?;
    let is_name = |token: &&Token| matches!(&token.kind, TokenKind::Ident(found) if found == name);
    let found = tokens[arrow..].iter().find(is_name)?.span;
    let is_first_line = found.line == 1;
    Some(Span {
        line: start.line + found.line - 1,
        col: if is_first_line {
            start.col + found.col - 1
        } else {
            found.col
        },
        start: start.start + found.start,
        end: start.start + found.end,
    })
}

/// The name that the engines give to the function of a method.
pub(crate) fn method_symbol(target: &str, method: &str) -> String {
    format!("{}__{method}", base_type(target))
}

struct Program<'a> {
    entry: &'a str,
    files: BTreeMap<&'a str, &'a Module>,
    sources: BTreeMap<&'a str, &'a str>,
    definitions: BTreeMap<&'a str, BTreeMap<&'a str, &'a Item>>,
    /// The number of modules with a test of this name.
    tests: BTreeMap<&'a str, usize>,
    /// Library modules that the compiler links by the names of their items.
    linked: BTreeSet<&'a str>,
    /// The methods of each type, by its module and name.
    methods: BTreeMap<(&'a str, &'a str), BTreeSet<&'a str>>,
    /// The functions of the methods of built-in types.
    built_in_methods: BTreeSet<String>,
    /// The name in the joined module of each item, by its module and name.
    texts: BTreeMap<(&'a str, &'a str), String>,
    /// Type parameters must stay distinct from concrete types after removing qualifiers.
    parameters: BTreeSet<&'a str>,
    /// All names of `texts`, and those of the functions of methods.
    taken: BTreeSet<String>,
    /// How the names of the copies of each generic item start.
    families: BTreeSet<String>,
}

impl<'a> Program<'a> {
    fn new<F: std::borrow::Borrow<SourceFile>>(
        entry: &'a str,
        files: &'a BTreeMap<String, F>,
        aliases: &'a BTreeMap<(String, String), String>,
    ) -> Self {
        let mut program = Self {
            entry,
            files: BTreeMap::new(),
            sources: BTreeMap::new(),
            definitions: BTreeMap::new(),
            tests: BTreeMap::new(),
            linked: BTreeSet::new(),
            methods: BTreeMap::new(),
            built_in_methods: BTreeSet::new(),
            texts: BTreeMap::new(),
            parameters: BTreeSet::new(),
            taken: BTreeSet::new(),
            families: BTreeSet::new(),
        };
        for (name, file) in files {
            let (path, source, module) = file.borrow();
            program.files.insert(name, module);
            program.sources.insert(name, source);
            if path.starts_with("<stdlib>") && crate::stdlib::is_linked_by_name(name) {
                program.linked.insert(name);
            }
            for item in &module.items {
                program
                    .parameters
                    .extend(type_params(item).iter().map(String::as_str));
                if let Item::Impl(im) = item {
                    program
                        .parameters
                        .extend(im.type_params.iter().map(String::as_str));
                    for method in &im.methods {
                        program
                            .parameters
                            .extend(method.type_params.iter().map(String::as_str));
                    }
                }
            }
            let named = |item: &'a Item| Some((item_name(item)?, item));
            let definitions = module.items.iter().filter_map(named).collect();
            program.definitions.insert(name, definitions);
            let tests: BTreeSet<&str> = module
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Test(t) => Some(t.name.as_str()),
                    _ => None,
                })
                .collect();
            for test in tests {
                *program.tests.entry(test).or_default() += 1;
            }
        }
        let mut methods: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let mut built_in_methods = BTreeSet::new();
        for (module, file) in files {
            let parsed = &file.borrow().2;
            let resolver = Resolver::new(&program, module, aliases);
            for item in &parsed.items {
                let Item::Impl(im) = item else { continue };
                let names = im.methods.iter().map(|m| m.name.as_str());
                match resolver.item_of(base_type(&im.target_ty)) {
                    Some(target) => methods.entry(target).or_default().extend(names),
                    None => built_in_methods.extend(names.map(|m| method_symbol(&im.target_ty, m))),
                }
            }
        }
        program.methods = methods;
        program.built_in_methods = built_in_methods;
        program.name_items(&BTreeSet::new());
        program
    }

    /// Gives each item its name in the joined module. No item of the entry module keeps a name of
    /// `reserved`.
    fn name_items(&mut self, reserved: &BTreeSet<String>) {
        self.texts.clear();
        self.taken = self.built_in_methods.clone();
        // Keep one canonical declaration per length. Other generated structs
        // retain distinct names to preserve source-to-merged item positions.
        let mut arrays = BTreeSet::new();
        let (mut imported, mut own) = (Vec::new(), Vec::new());
        for (&module, definitions) in &self.definitions {
            for (&name, item) in definitions {
                let is_entry = module == self.entry;
                // The checker refuses a function with the name of a built-in one.
                let keeps = arrays::generated(item) && arrays.insert(name)
                    || self.linked.contains(module)
                    || BUILT_IN.contains(&name)
                    || is_entry && (name == "main" || matches!(item, Item::Table(_)));
                if keeps {
                    self.texts.insert((module, name), name.to_string());
                } else if matches!(item, Item::Table(t) if t.durable) {
                    self.texts
                        .insert((module, name), format!("{module}__{name}"));
                } else if is_entry {
                    own.push((module, name));
                } else {
                    imported.push((module, name));
                }
            }
        }
        self.families.clear();
        for (key, text) in &self.texts {
            self.taken.extend(self.symbols(*key, text));
            self.families.extend(self.family(*key, text));
        }
        self.reserve_linked(reserved);
        for key in imported {
            self.take_long(key);
        }
        own.retain(|key| reserved.contains(key.1) || !self.take(*key, key.1.to_string()));
        for key in own {
            self.take_long(key);
        }
    }

    /// The compiler can add the items of a library module later, also without an import. It leaves
    /// out the types that the entry module defines.
    fn reserve_linked(&mut self, reserved: &BTreeSet<String>) {
        for (module, parsed) in crate::stdlib::linked_modules() {
            if self.linked.contains(module) {
                continue;
            }
            for item in &parsed.items {
                let name = match item {
                    Item::Impl(im) => base_type(&im.target_ty),
                    _ => item_name(item).unwrap_or_default(),
                };
                if self.has(self.entry, name) && !reserved.contains(name) {
                    continue;
                }
                if let Item::Impl(im) = item {
                    let methods = im.methods.iter().map(|m| method_symbol(name, &m.name));
                    self.taken.extend(methods);
                } else if name.contains("__") {
                    self.taken.insert(name.to_string());
                }
                if !type_params(item).is_empty() {
                    self.families.insert(format!("{name}__"));
                }
            }
        }
    }

    fn take_long(&mut self, key: (&'a str, &'a str)) {
        let long = format!("{}__{}", key.0, key.1);
        let mut text = long.clone();
        let mut number = 2;
        while !self.take(key, text) {
            text = format!("n{number}__{long}");
            number += 1;
        }
    }

    /// The names that the joined module gets with the item `key` under the name `text`.
    fn symbols(&self, key: (&'a str, &'a str), text: &str) -> Vec<String> {
        let methods = self.methods.get(&key).into_iter().flatten();
        let methods = methods.map(|method| method_symbol(text, method));
        methods.chain([text.to_string()]).collect()
    }

    /// How the names of the copies of a generic item start, such as `Box__u64`.
    fn family(&self, key: (&'a str, &'a str), text: &str) -> Option<String> {
        let is_generic = !type_params(self.definitions[key.0][key.1]).is_empty();
        is_generic.then(|| format!("{text}__"))
    }

    /// Gives the item `key` the name `text`, if nothing else in the joined module can have it or a
    /// name that comes with it.
    fn take(&mut self, key: (&'a str, &'a str), text: String) -> bool {
        if self.parameters.contains(text.as_str())
            && matches!(
                self.definitions[key.0][key.1],
                Item::Struct(_) | Item::Typestate(_) | Item::TypeAlias(_)
            )
        {
            return false;
        }
        let symbols = self.symbols(key, &text);
        let family = self.family(key, &text);
        let is_in = |family: &String, name: &String| name.starts_with(family.as_str());
        let is_free = !symbols.iter().any(|symbol| {
            self.taken.contains(symbol) || self.families.iter().any(|f| is_in(f, symbol))
        }) && !family.iter().any(|family| {
            let mut after = self.taken.range(family.clone()..);
            after.next().is_some_and(|name| is_in(family, name))
        });
        if is_free {
            self.taken.extend(symbols);
            self.families.extend(family);
            self.texts.insert(key, text);
        }
        is_free
    }

    /// Whether a variable of `module` cannot have the name `name` in the joined module.
    fn is_taken(&self, module: &str, name: &str) -> bool {
        // An engine may look for an item of this name first.
        let is_entry_item = module != self.entry && self.has(self.entry, name);
        self.taken.contains(name) && (name.contains("__") || is_entry_item)
    }

    fn is_entry_table(&self, name: &str) -> bool {
        let item = self.definitions[self.entry].get(name);
        matches!(item, Some(Item::Table(_)))
    }

    fn has(&self, module: &str, name: &str) -> bool {
        self.definitions
            .get(module)
            .is_some_and(|definitions| definitions.contains_key(name))
    }

    /// The name of an item in the joined module.
    fn text(&self, module: &str, name: &str) -> String {
        self.texts[&(module, name)].clone()
    }
}

/// The built-in types, modules and effects, and the built-in functions that are no keywords.
const LANGUAGE: [&str; 25] = [
    "abs", "labs", "Arena", "AuditLog", "Channel", "Clock", "Console", "Drop", "Ffi", "Fs", "Gpu",
    "I64", "Io", "Map", "Mem", "Net", "Out", "Ptr", "Rand", "Range", "Str", "StrBuf", "Task",
    "Tensor", "Vec",
];

/// Whether the compiler gives `name` a meaning of its own.
fn is_built_in(name: &str) -> bool {
    BUILT_IN.contains(&name)
        || LANGUAGE.contains(&name)
        || crate::opt::shorthand::enum_of(name).is_some()
        || crate::stdlib::is_linked_item(name)
}

/// How many arguments of the table operation `method` are the names of columns. They come first.
fn leading_columns(method: &str) -> usize {
    let params = builtins::lookup(builtins::TABLE, method, false).map_or(&[][..], |op| op.params);
    params
        .iter()
        .take_while(|param| **param == "Column")
        .count()
}

#[derive(Default)]
struct ItemIndex<'a> {
    ids: BTreeMap<(&'a str, &'a str), usize>,
    methods: BTreeMap<&'a str, Vec<usize>>,
}

/// Resolve references lazily, in exactly the item order used by merge_files.
/// Source identities survive any renaming caused by collisions during linking.
pub fn resolved_edges(ws: &crate::frontend::workspace::SharedWorkspace) -> Vec<Vec<usize>> {
    resolved_file_edges(&ws.merged.name, &ws.files, &ws.aliases)
}

pub fn resolved_file_edges<F: std::borrow::Borrow<SourceFile>>(
    entry: &str,
    files: &BTreeMap<String, F>,
    aliases: &BTreeMap<(String, String), String>,
) -> Vec<Vec<usize>> {
    let program = Program::new(entry, files, aliases);
    let modules = files
        .iter()
        .filter(|(name, _)| *name != entry)
        .chain(files.get_key_value(entry));
    let mut index = ItemIndex::default();
    let mut next = 0;
    for (module, file) in modules.clone() {
        for item in &file.borrow().2.items {
            if let Some(name) = item_name(item) {
                index.ids.insert((module, name), next);
            }
            if let Item::Impl(im) = item {
                for method in &im.methods {
                    index.methods.entry(&method.name).or_default().push(next);
                }
            }
            next += 1;
        }
    }
    let mut edges = vec![Vec::new(); next];
    let mut id = 0;
    for (module, file) in modules {
        let mut resolver = Resolver::new(&program, module, aliases);
        resolver.index = Some(&index);
        for item in &file.borrow().2.items {
            resolver.collect_references(item);
            edges[id].extend(std::mem::take(&mut resolver.edges));
            // Lowering invokes Drop implicitly, including for owned fields. Link
            // only the resolved target type back to its destructor.
            if let Item::Impl(im) = item
                && im.trait_name == "Drop"
                && let Some(target) = resolver.item_of(base_type(&im.target_ty))
            {
                edges[index.ids[&target]].push(id);
            }
            id += 1;
        }
    }
    edges
}

struct Local {
    source: String,
    linked: String,
    callable: bool,
}

struct Resolver<'p, 'a> {
    index: Option<&'p ItemIndex<'a>>,
    edges: BTreeSet<usize>,
    program: &'p Program<'a>,
    module: &'a str,
    /// What can stand before `::`, and the module that it means.
    prefixes: BTreeMap<&'a str, &'a str>,
    /// The modules that this one imports.
    imports: BTreeSet<&'a str>,
    /// The type parameters in scope.
    types: Vec<String>,
    /// The variables in scope, with their names in the joined module.
    locals: Vec<Local>,
    /// The names that the current item calls.
    called: BTreeSet<String>,
    /// The items that the current item refers to with a prefix, by their names in the joined module.
    qualified: BTreeSet<String>,
    /// The names in the joined module of the variables of the current item, with their names in the
    /// source.
    bound: BTreeMap<String, String>,
    /// The names in the joined module with a meaning that is not an item.
    reserved: BTreeSet<String>,
    violations: Vec<VisibilityViolation>,
    span: Span,
}

impl<'p, 'a> Resolver<'p, 'a> {
    fn new(
        program: &'p Program<'a>,
        module: &'a str,
        aliases: &'a BTreeMap<(String, String), String>,
    ) -> Self {
        let mut prefixes = BTreeMap::new();
        let mut imports = BTreeSet::new();
        for spec in &program.files[module].imports {
            let (path, alias) = crate::workspace::parse_import_spec(spec);
            let leaf = path.rsplit("::").next().unwrap_or(path);
            let declared = aliases.get(&(module.to_string(), path.to_string()));
            let Some((&target, _)) = [declared.map_or(path, String::as_str), leaf]
                .iter()
                .find_map(|name| program.files.get_key_value(*name))
            else {
                continue;
            };
            if target != module {
                imports.insert(target);
            }
            prefixes.insert(path, target);
            prefixes.insert(alias.unwrap_or(leaf), target);
        }
        // Direct merges can bypass the loader's import conflict checks.
        prefixes.insert(module, module);
        for target in imports.iter().copied() {
            prefixes.entry(target).or_insert(target);
        }
        Self {
            index: None,
            edges: BTreeSet::new(),
            program,
            module,
            prefixes,
            imports,
            types: Vec::new(),
            locals: Vec::new(),
            called: BTreeSet::new(),
            qualified: BTreeSet::new(),
            bound: BTreeMap::new(),
            reserved: BTreeSet::new(),
            violations: Vec::new(),
            span: Span::default(),
        }
    }

    fn collect_references(&mut self, item: &Item) {
        // The names of variables depend on what the item refers to.
        self.called.clear();
        self.qualified.clear();
        self.bound.clear();
        let reported = self.violations.len();
        self.item(&mut item.clone());
        self.violations.truncate(reported);
    }

    fn resolved(&mut self, item: &Item) -> Item {
        self.collect_references(item);
        let mut item = item.clone();
        self.item(&mut item);
        item
    }

    fn report(&mut self, target: &str, symbol: &str, problem: NameProblem) {
        self.violations.push(VisibilityViolation {
            caller_module: self.module.to_string(),
            target_module: target.to_string(),
            symbol: symbol.to_string(),
            problem,
            span: self.span,
        });
    }

    /// Whether `raw` refers to a private item of this module.
    fn is_own_private(&self, raw: &str) -> bool {
        let (prefix, name) = raw.rsplit_once("::").unwrap_or((self.module, raw));
        self.prefixes.get(prefix) == Some(&self.module)
            && self.program.has(self.module, name)
            && is_private(self.program.files[self.module], name)
    }

    /// The modules with an item that `name`, without a prefix, can mean here.
    fn candidates(&self, name: &str) -> Vec<&'a str> {
        if self.program.has(self.module, name) {
            return vec![self.module];
        }
        self.imports
            .iter()
            .copied()
            .filter(|m| self.program.has(m, name) && !is_private(self.program.files[*m], name))
            .collect()
    }

    /// The module and the name of the item that `raw` refers to.
    fn find(&mut self, raw: &str) -> Option<(&'a str, String)> {
        let program = self.program;
        if let Some((prefix, name)) = raw.rsplit_once("::") {
            let Some(&module) = self.prefixes.get(prefix) else {
                self.report(prefix, name, NameProblem::NotImported);
                return None;
            };
            if !program.has(module, name) {
                self.report(module, name, NameProblem::Missing);
                return None;
            }
            if module != self.module && is_private(program.files[module], name) {
                self.report(module, name, NameProblem::Private);
            }
            return Some((module, name.to_string()));
        }
        let module = match self.candidates(raw)[..] {
            [module] => module,
            [first, second, ..] => {
                let other = second.to_string();
                self.report(first, raw, NameProblem::Ambiguous { other });
                first
            }
            [] => {
                let imports = self.imports.iter().copied();
                let mut private = imports.filter(|m| program.has(m, raw));
                let first = private.next().filter(|_| !is_built_in(raw))?;
                let problem = match private.next() {
                    Some(other) => NameProblem::Ambiguous {
                        other: other.to_string(),
                    },
                    None => NameProblem::Private,
                };
                self.report(first, raw, problem);
                first
            }
        };
        Some((module, raw.to_string()))
    }

    /// The name in the joined module of the item that `raw` refers to.
    fn reference(&mut self, raw: &str) -> String {
        if let Some((module, name)) = self.find(raw) {
            if let Some(index) = self.index {
                self.edges.insert(index.ids[&(module, name.as_str())]);
            }
            let text = self.program.text(module, &name);
            if raw.contains("::") {
                self.qualified.insert(text.clone());
            }
            return text;
        }
        // A name without a meaning here must not get the meaning that it has in the entry module.
        let is_kept = raw == "main" || self.program.is_entry_table(raw) && !is_built_in(raw);
        if is_kept && self.module != self.program.entry {
            let mut text = format!("{}__{raw}", self.module);
            while self.program.taken.contains(&text) {
                text.push('_');
            }
            return text;
        }
        self.reserved.insert(raw.to_string());
        raw.to_string()
    }

    /// The item that `raw` refers to, if it is one.
    fn definition(&self, raw: &str) -> Option<&'a Item> {
        let (module, name) = self.item_of(raw)?;
        self.program.definitions[module].get(name).copied()
    }

    /// The module and the name of the item that `raw` refers to, if it is one.
    fn item_of(&self, raw: &str) -> Option<(&'a str, &'a str)> {
        let (module, name) = match raw.rsplit_once("::") {
            Some((prefix, name)) => (*self.prefixes.get(prefix)?, name),
            None => (*self.candidates(raw).first()?, raw),
        };
        let (name, _) = self.program.definitions[module].get_key_value(name)?;
        Some((module, name))
    }

    fn local(&self, name: &str) -> Option<String> {
        self.binding(name).map(|local| local.linked.clone())
    }

    fn binding(&self, name: &str) -> Option<&Local> {
        self.locals.iter().rev().find(|local| local.source == name)
    }

    /// A call by the name of a variable runs the variable if it is a closure, and otherwise the
    /// function of the same name. Only the checker knows the type, so both get the same name. But
    /// if the item with the variable also refers to the function with a prefix, that has to stay
    /// the function, and a call without a prefix is one of the variable.
    fn bind(&mut self, name: &mut String) {
        self.bind_value(name, false);
    }

    fn bind_value(&mut self, name: &mut String, callable: bool) {
        let item = match self.candidates(name)[..] {
            [module] => Some(self.program.text(module, name)),
            _ => None,
        };
        let shared = item.filter(|text| self.called.contains(name) || text == name);
        let is_qualified = |text: &String| self.qualified.contains(text);
        let is_free = |text: &String| {
            let is_other = self.bound.get(text).is_some_and(|source| source != name);
            !is_other && !self.program.is_taken(self.module, text)
        };
        let text = match shared {
            Some(text) if !is_qualified(&text) => text,
            None if is_free(name) => name.clone(),
            _ => {
                let mut text = format!("{name}__local");
                while !is_free(&text) {
                    text.push_str("__local");
                }
                text
            }
        };
        self.bound.insert(text.clone(), name.clone());
        self.locals.push(Local {
            source: std::mem::replace(name, text.clone()),
            linked: text,
            callable,
        });
    }

    /// A variable, or else an item.
    fn place(&mut self, name: &mut String) {
        *name = match self.local(name) {
            Some(text) => text,
            None => self.reference(name),
        };
    }

    /// Runs `f` and forgets the variables that it binds.
    fn scope(&mut self, f: impl FnOnce(&mut Self)) {
        let outer = self.locals.len();
        f(self);
        self.locals.truncate(outer);
    }

    fn type_scope(&mut self, params: &[String], f: impl FnOnce(&mut Self)) {
        let outer = self.types.len();
        self.types.extend_from_slice(params);
        f(self);
        self.types.truncate(outer);
    }

    /// The text of a type, such as `Box<lib::Record>`.
    fn type_text(&mut self, text: &mut String) {
        if text.starts_with('$') || self.types.contains(text) {
            return;
        }
        let args = text
            .split_once('<')
            .and_then(|(base, args)| Some((base, args.strip_suffix('>')?)));
        let Some((base, args)) = args else {
            *text = self.reference(text);
            return;
        };
        let args: Vec<String> = split_top_level(args, ',')
            .into_iter()
            .map(|arg| {
                if self.is_state(base, arg) {
                    return arg.to_string();
                }
                let mut ty = TypeExpr::parse(arg);
                self.ty(&mut ty);
                ty.display()
            })
            .collect();
        *text = format!("{}<{}>", self.type_base(base), args.join(","));
    }

    /// The name of a type with arguments. All modules share the type of the arrays of one length.
    fn type_base(&mut self, base: &str) -> String {
        let item = self.program.definitions[self.module].get(base);
        if item.is_some_and(|item| arrays::generated(item)) {
            base.to_owned()
        } else {
            self.reference(base)
        }
    }

    /// Whether `Base<arg>` is the enum `Base` in the state `arg`.
    fn is_state(&self, base: &str, arg: &str) -> bool {
        matches!(self.definition(base), Some(Item::Typestate(ts)) if ts.has_state(arg))
    }

    fn ty(&mut self, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Fn { params, ret, uses } => {
                for param in params {
                    self.ty(param);
                }
                self.ty(ret);
                self.uses(uses);
                *uses = normalize_uses(std::mem::take(uses));
            }
            TypeExpr::Named(text) | TypeExpr::Key(text) => self.type_text(text),
            TypeExpr::Typestate(base, arg) => {
                if !self.is_state(base, arg) {
                    self.type_text(arg);
                }
                *base = self.type_base(base);
            }
            TypeExpr::Union(alternatives) => {
                for alternative in alternatives {
                    self.ty(alternative);
                }
            }
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.ty(inner),
            TypeExpr::I64
            | TypeExpr::U64
            | TypeExpr::F64
            | TypeExpr::Bool
            | TypeExpr::Str
            | TypeExpr::Unit => {}
        }
    }

    /// The caller of a function has to declare its effects, also those that only its module can
    /// perform. So a `uses` can name a private table or effect.
    fn uses(&mut self, uses: &mut [String]) {
        for effect in uses {
            let reported = self.violations.len();
            *effect = self.reference(effect);
            let mut at = 0;
            self.violations.retain(|v| {
                at += 1;
                at <= reported || v.problem != NameProblem::Private
            });
        }
    }

    fn fields(&mut self, fields: &mut [FieldDef]) {
        for field in fields {
            self.span = field.span;
            self.ty(&mut field.ty);
        }
    }

    /// Parameters that no body can use.
    fn signature(&mut self, params: &mut [Param], ret: &mut TypeExpr) {
        let start = self.span;
        for param in params {
            self.span = param.span;
            self.ty(&mut param.ty);
        }
        self.span = start;
        let reported = self.violations.len();
        self.ty(ret);
        for violation in &mut self.violations[reported..] {
            let source = self.program.sources[self.module];
            if let Some(place) = place_in_result(source, start, &violation.symbol) {
                violation.span = place;
            }
        }
    }

    fn item(&mut self, item: &mut Item) {
        let (program, module) = (self.program, self.module);
        let full = |name: &mut String| *name = program.text(module, name);
        match item {
            Item::Struct(s) => {
                full(&mut s.name);
                let params = s.type_params.clone();
                self.type_scope(&params, |r| r.fields(&mut s.fields));
            }
            Item::Table(t) => {
                full(&mut t.name);
                self.fields(&mut t.fields);
            }
            Item::Typestate(ts) => {
                full(&mut ts.name);
                let params = ts.type_params.clone();
                self.type_scope(&params, |r| {
                    for variant in &mut ts.variants {
                        r.fields(&mut variant.fields);
                    }
                });
            }
            Item::Effect(ef) => {
                full(&mut ef.name);
                for op in &mut ef.ops {
                    self.span = op.span;
                    self.signature(&mut op.params, &mut op.ret_ty);
                }
            }
            Item::ExternFn(ef) => {
                full(&mut ef.name);
                self.span = ef.span;
                self.signature(&mut ef.params, &mut ef.ret_ty);
                self.uses(ef.uses.as_deref_mut().unwrap_or_default());
            }
            Item::TypeAlias(td) => {
                full(&mut td.name);
                self.span = td.span;
                self.ty(&mut td.base_ty);
                self.scope(|r| {
                    r.bind(&mut "self".to_string());
                    r.expr(&mut td.predicate);
                });
            }
            Item::Trait(tr) => {
                full(&mut tr.name);
                for m in &mut tr.methods {
                    self.span = m.span;
                    self.signature(&mut m.params, &mut m.ret_ty);
                    self.uses(&mut m.uses);
                }
            }
            Item::Impl(im) => {
                self.span = im.span;
                if !im.trait_name.is_empty() {
                    // The methods of a trait are as visible as the trait. Only its own module can
                    // implement a private one.
                    if self.is_own_private(&im.trait_name) {
                        im.methods
                            .iter_mut()
                            .for_each(|method| method.is_priv = true);
                    }
                    im.trait_name = self.reference(&im.trait_name);
                }
                let params = im.type_params.clone();
                self.type_scope(&params, |r| {
                    r.type_text(&mut im.target_ty);
                    for method in &mut im.methods {
                        r.function(method);
                    }
                });
            }
            Item::Fn(f) => {
                full(&mut f.name);
                self.function(f);
            }
            Item::Test(t) => {
                if module != program.entry && program.tests[t.name.as_str()] > 1 {
                    t.name = format!("{module}::{}", t.name);
                }
                self.block(&mut t.body);
            }
        }
    }

    fn function(&mut self, f: &mut FnDef) {
        self.span = f.span;
        let mut params = f.type_params.clone();
        params.extend(f.effect_params.iter().cloned());
        self.type_scope(&params, |r| {
            r.scope(|r| {
                for (_, bound) in &mut f.type_bounds {
                    *bound = r.reference(bound);
                }
                r.signature(&mut f.params, &mut f.ret_ty);
                for param in &mut f.params {
                    r.bind_value(&mut param.name, matches!(param.ty, TypeExpr::Fn { .. }));
                }
                r.uses(&mut f.uses);
                r.exprs(&mut f.requires);
                r.exprs(&mut f.decreases);
                r.scope(|r| {
                    if let Some(result) = &mut f.ensures_bind {
                        r.bind(result);
                    }
                    r.exprs(&mut f.ensures);
                });
                r.block(&mut f.body);
            });
        });
    }

    fn block(&mut self, block: &mut Block) {
        self.scope(|r| {
            for stmt in &mut block.stmts {
                r.stmt(stmt);
            }
            if let Some(tail) = &mut block.tail {
                r.expr(tail);
            }
        });
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Some(ty) = ty {
                    self.span = *span;
                    self.ty(ty);
                }
                self.expr(value);
                let callable = matches!(ty, Some(TypeExpr::Fn { .. }))
                    || matches!(value, Expr::Closure { .. });
                self.bind_value(name, callable);
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                self.span = *span;
                match target {
                    LValue::Var(base, _) | LValue::Field { base, .. } => self.place(base),
                    LValue::TableField {
                        table: base, key, ..
                    }
                    | LValue::Index {
                        base, index: key, ..
                    } => {
                        self.place(base);
                        self.expr(key);
                    }
                }
                self.expr(value);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => self.exprs(value),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond);
                self.exprs(invariants);
                self.exprs(decreases);
                self.block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                self.scope(|r| {
                    r.bind(var);
                    r.block(body);
                });
            }
            Stmt::ParFor {
                var,
                start,
                end,
                reduce,
                body,
                span,
            } => {
                self.expr(start);
                self.expr(end);
                if let Some((total, _)) = reduce {
                    self.span = *span;
                    self.place(total);
                }
                self.scope(|r| {
                    r.bind(var);
                    r.block(body);
                });
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter);
                self.scope(|r| {
                    r.bind(var);
                    r.block(body);
                });
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.expr(expr),
        }
    }

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e mut Expr>) {
        for expr in exprs {
            self.expr(expr);
        }
    }

    fn pattern(&mut self, pattern: &mut Pattern) {
        match pattern {
            Pattern::Variant {
                typestate, bind, ..
            } => {
                self.type_text(typestate);
                if let Some(name) = bind {
                    self.bind(name);
                }
            }
            Pattern::Bind(name) => self.bind(name),
            Pattern::Tuple(patterns) | Pattern::Or(patterns) => {
                for pattern in patterns {
                    self.pattern(pattern);
                }
            }
            Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        self.span = expr.span();
        // Receiver types are unavailable here. Keep all implementations of the
        // invoked method, without treating a free function as a method.
        if let Some(index) = self.index
            && let Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. } = expr
            && let Some(ids) = index.methods.get(source_method(method))
        {
            self.edges.extend(ids);
        }
        match expr {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => {}
            Expr::Var(name, _) => self.place(name),
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr),
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::TableIndex { table, key, .. } => {
                self.place(table);
                self.expr(key);
            }
            Expr::StructLit { name, fields, .. }
            | Expr::VariantLit {
                typestate: name,
                fields,
                ..
            } => {
                self.type_text(name);
                self.exprs(fields.iter_mut().map(|(_, value)| value));
            }
            Expr::Call { callee, args, .. } => {
                // A non-callable local can share a name with a callable item (see bind).
                if let Some(index) = self.index
                    && self.binding(callee).is_some_and(|local| !local.callable)
                    && let Some(key) = self.item_of(callee)
                {
                    self.edges.insert(index.ids[&key]);
                }
                self.called.insert(callee.clone());
                self.place(callee);
                self.exprs(args.iter_mut().map(|arg| &mut arg.expr));
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let mut columns = 0;
                if let Some(text) = self.local(receiver) {
                    *receiver = text;
                } else {
                    if matches!(self.definition(receiver), Some(Item::Table(_))) {
                        columns = leading_columns(method);
                    }
                    self.type_text(receiver);
                }
                self.exprs(args.iter_mut().skip(columns).map(|arg| &mut arg.expr));
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver);
                self.exprs(args.iter_mut().map(|arg| &mut arg.expr));
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.span = arm.span;
                    self.scope(|r| {
                        r.pattern(&mut arm.pattern);
                        r.exprs(&mut arm.guard);
                        r.expr(&mut arm.body);
                    });
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::Handle {
                body, effect, arms, ..
            } => {
                *effect = self.reference(effect);
                self.expr(body);
                for arm in arms {
                    self.scope(|r| {
                        for param in &mut arm.params {
                            r.bind(param);
                        }
                        r.expr(&mut arm.body);
                    });
                }
            }
            Expr::Closure { params, body, .. } => self.scope(|r| {
                for param in params {
                    r.bind(param);
                }
                r.expr(body);
            }),
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(expr) = part {
                        self.expr(expr);
                    }
                }
            }
            Expr::VecLit { elems, ty, .. } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.exprs(elems);
            }
        }
    }
}
