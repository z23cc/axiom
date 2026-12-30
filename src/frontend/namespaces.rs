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
//! the short one.

use crate::ast::*;
use crate::verify::check::BUILT_IN;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

type Files = BTreeMap<String, (PathBuf, String, Module)>;

pub fn merge_namespaced_modules(entry: &str, files: &Files) -> Module {
    merge_namespaced_modules_with_aliases(entry, files, &BTreeMap::new())
}

pub fn merge_namespaced_modules_with_aliases(
    entry: &str,
    files: &Files,
    import_aliases: &BTreeMap<(String, String), String>,
) -> Module {
    let mut program = Program::new(entry, files);
    let modules: Vec<&String> = files
        .keys()
        .filter(|name| *name != entry)
        .chain(files.keys().filter(|name| *name == entry))
        .collect();
    let join = |program: &Program| {
        let mut items = Vec::new();
        let mut reserved = BTreeSet::new();
        let mut violations = Vec::new();
        for name in &modules {
            let mut resolver = Resolver::new(program, name, import_aliases);
            for item in &files[*name].2.items {
                items.push(resolver.resolved(item));
            }
            violations.append(&mut resolver.violations);
            if *name != entry {
                reserved.append(&mut resolver.reserved);
            }
        }
        (items, reserved, violations)
    };
    let (mut items, reserved, mut visibility_violations) = join(&program);
    program.reserved.extend(reserved);
    if program.reserved.iter().any(|name| program.has(entry, name)) {
        (items, _, visibility_violations) = join(&program);
    }

    Module {
        name: entry.to_string(),
        imports: Vec::new(),
        items,
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        pure_modules: files
            .values()
            .flat_map(|(_, _, m)| m.pure_modules.iter().cloned())
            .collect(),
        visibility_violations,
    }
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
        Self {
            program: Program::new(entry, files),
            aliases,
        }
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

pub(crate) fn item_name(item: &Item) -> Option<&str> {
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

/// The type of an impl without its type arguments.
pub(crate) fn base_type(target: &str) -> &str {
    target.split('<').next().unwrap_or(target)
}

/// The name that the engines give to the function of a method.
pub(crate) fn method_symbol(target: &str, method: &str) -> String {
    format!("{}__{method}", base_type(target))
}

struct Program<'a> {
    entry: &'a str,
    files: &'a Files,
    definitions: BTreeMap<&'a str, BTreeMap<&'a str, &'a Item>>,
    /// The number of modules with a test of this name.
    tests: BTreeMap<&'a str, usize>,
    /// Library modules that the compiler links by the names of their items.
    linked: BTreeSet<&'a str>,
    /// The names in the joined module that an item of the entry module cannot have.
    reserved: BTreeSet<String>,
}

impl<'a> Program<'a> {
    fn new(entry: &'a str, files: &'a Files) -> Self {
        let mut program = Self {
            entry,
            files,
            definitions: BTreeMap::new(),
            tests: BTreeMap::new(),
            linked: BTreeSet::new(),
            reserved: BTreeSet::new(),
        };
        for (name, (path, _, module)) in files {
            if path.starts_with("<stdlib>") && crate::stdlib::is_linked_by_name(name) {
                program.linked.insert(name);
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
        let mut names = BTreeSet::new();
        for (module, definitions) in &program.definitions {
            if *module != entry {
                names.extend(definitions.keys().map(|name| program.text(module, name)));
            }
        }
        for (module, (_, _, parsed)) in files.iter().filter(|(name, _)| *name != entry) {
            for item in &parsed.items {
                let Item::Impl(im) = item else { continue };
                let target = program.text(module, base_type(&im.target_ty));
                names.extend(im.methods.iter().map(|m| method_symbol(&target, &m.name)));
            }
        }
        program.reserved = names;
        program
    }

    fn has(&self, module: &str, name: &str) -> bool {
        self.definitions
            .get(module)
            .is_some_and(|definitions| definitions.contains_key(name))
    }

    fn is_private(&self, module: &str, name: &str) -> bool {
        let module = &self.files[module].2;
        module.private_symbols.contains(name)
            || (!module.public_symbols.is_empty() && !module.public_symbols.contains(name))
    }

    /// The name of an item in the joined module.
    fn text(&self, module: &str, name: &str) -> String {
        let keeps = if module == self.entry {
            name == "main" || !self.reserved.contains(name)
        } else {
            self.linked.contains(module)
        };
        // The checker refuses a function with the name of a built-in one.
        if keeps || BUILT_IN.contains(&name) {
            name.to_string()
        } else {
            format!("{module}__{name}")
        }
    }
}

/// The built-in types, modules and effects, and the built-in functions that are no keywords.
const LANGUAGE: [&str; 26] = [
    "abs", "labs", "Arena", "AuditLog", "Channel", "Clock", "Console", "Drop", "Ffi", "Fs", "Gpu",
    "I64", "Io", "Map", "Mem", "Net", "Out", "Ptr", "Rand", "Range", "Str", "StrBuf", "Task",
    "Tensor", "Time", "Vec",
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
    match method {
        "sum" | "add_all" | "map_gpu" | "map_reduce_sum_gpu" | "gpu_apply" => 1,
        "gpu_apply2" => 2,
        _ => 0,
    }
}

struct Resolver<'a> {
    program: &'a Program<'a>,
    module: &'a str,
    /// What can stand before `::`, and the module that it means.
    prefixes: BTreeMap<&'a str, &'a str>,
    /// The modules that this one imports.
    imports: BTreeSet<&'a str>,
    /// The type parameters in scope.
    types: Vec<String>,
    /// The variables in scope, with their names in the joined module.
    locals: Vec<(String, String)>,
    /// The names that the current item calls.
    called: BTreeSet<String>,
    /// The names in the joined module with a meaning that is not an item.
    reserved: BTreeSet<String>,
    violations: Vec<VisibilityViolation>,
    span: Span,
}

impl<'a> Resolver<'a> {
    fn new(
        program: &'a Program<'a>,
        module: &'a str,
        aliases: &'a BTreeMap<(String, String), String>,
    ) -> Self {
        let mut prefixes = BTreeMap::from([(module, module)]);
        let mut imports = BTreeSet::new();
        for spec in &program.files[module].2.imports {
            let (path, alias) = crate::workspace::parse_import_spec(spec);
            let leaf = path.rsplit("::").next().unwrap_or(path);
            let declared = aliases.get(&(module.to_string(), path.to_string()));
            let Some((target, _)) = [declared.map_or(path, String::as_str), leaf]
                .iter()
                .find_map(|name| program.files.get_key_value(*name))
            else {
                continue;
            };
            if target != module {
                imports.insert(target.as_str());
            }
            // The name of a module gives way to an alias.
            prefixes.entry(target).or_insert(target);
            prefixes.insert(path, target);
            prefixes.insert(leaf, target);
            if let Some(alias) = alias {
                prefixes.insert(alias, target);
            }
        }
        Self {
            program,
            module,
            prefixes,
            imports,
            types: Vec::new(),
            locals: Vec::new(),
            called: BTreeSet::new(),
            reserved: BTreeSet::new(),
            violations: Vec::new(),
            span: Span::default(),
        }
    }

    fn resolved(&mut self, item: &Item) -> Item {
        // The names of variables depend on what the item calls.
        self.called.clear();
        let reported = self.violations.len();
        self.item(&mut item.clone());
        self.violations.truncate(reported);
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

    /// The modules with an item that `name`, without a prefix, can mean here.
    fn candidates(&self, name: &str) -> Vec<&'a str> {
        if self.program.has(self.module, name) {
            return vec![self.module];
        }
        let imports = self.imports.iter().copied();
        imports
            .filter(|m| self.program.has(m, name) && !self.program.is_private(m, name))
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
            if module != self.module && program.is_private(module, name) {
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
                let private = imports.clone().find(|m| program.has(m, raw));
                let private = private.filter(|_| !is_built_in(raw))?;
                self.report(private, raw, NameProblem::Private);
                private
            }
        };
        Some((module, raw.to_string()))
    }

    /// The name in the joined module of the item that `raw` refers to.
    fn reference(&mut self, raw: &str) -> String {
        if let Some((module, name)) = self.find(raw) {
            return self.program.text(module, &name);
        }
        if raw == "main" && self.module != self.program.entry {
            return format!("{}__{raw}", self.module);
        }
        self.reserved.insert(raw.to_string());
        raw.to_string()
    }

    /// The item that `raw` refers to, if it is one.
    fn definition(&self, raw: &str) -> Option<&'a Item> {
        let (module, name) = match raw.rsplit_once("::") {
            Some((prefix, name)) => (*self.prefixes.get(prefix)?, name),
            None => (*self.candidates(raw).first()?, raw),
        };
        self.program.definitions[module].get(name).copied()
    }

    fn local(&mut self, name: &str) -> Option<String> {
        let (_, text) = self.locals.iter().rev().find(|(local, _)| local == name)?;
        let text = text.clone();
        // An engine may look for an item of this name first.
        self.reserved.insert(text.clone());
        Some(text)
    }

    /// A call by the name of a variable runs the variable if it is a closure, and otherwise the
    /// function of the same name. Only the checker knows the type, so both get the same name.
    fn bind(&mut self, name: &mut String) {
        let mut text = name.clone();
        if self.called.contains(name) {
            if let [module] = self.candidates(name)[..] {
                text = self.program.text(module, name);
            }
        }
        if text == *name && self.program.reserved.contains(name) && name.contains("__") {
            text.push_str("__local");
        }
        self.locals
            .push((std::mem::replace(name, text.clone()), text));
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
        let base = self.reference(base);
        *text = format!("{base}<{}>", args.join(","));
    }

    /// Whether `Base<arg>` is the enum `Base` in the state `arg`.
    fn is_state(&self, base: &str, arg: &str) -> bool {
        matches!(self.definition(base), Some(Item::Typestate(ts))
            if ts.type_params.is_empty() && ts.variants.iter().any(|v| v.name == arg))
    }

    fn ty(&mut self, ty: &mut TypeExpr) {
        if let Some((mut params, mut ret)) = ty.parse_fn_type() {
            for param in &mut params {
                self.ty(param);
            }
            self.ty(&mut ret);
            *ty = TypeExpr::fn_type(&params, &ret);
            return;
        }
        match ty {
            TypeExpr::Named(text) | TypeExpr::Key(text) => self.type_text(text),
            TypeExpr::Typestate(base, arg) => {
                if !self.is_state(base, arg) {
                    self.type_text(arg);
                }
                *base = self.reference(base);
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
        for param in params {
            self.span = param.span;
            self.ty(&mut param.ty);
        }
        self.ty(ret);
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
                }
            }
            Item::Impl(im) => {
                self.span = im.span;
                if !im.trait_name.is_empty() {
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
        let params = f.type_params.clone();
        self.type_scope(&params, |r| {
            r.scope(|r| {
                for (_, bound) in &mut f.type_bounds {
                    *bound = r.reference(bound);
                }
                r.signature(&mut f.params, &mut f.ret_ty);
                for param in &mut f.params {
                    r.bind(&mut param.name);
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
                self.bind(name);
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
