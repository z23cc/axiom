//! `axiom fix --visibility`: writes `pub` where another module uses a declaration, so that the
//! sources can change to `VisibilityRule::PrivateByDefault`.
//!
//! The linker says which items each item refers to, and the checker notes each method and field
//! that it could refuse as private. So these uses are exactly those that the new rule looks at, in
//! contracts and generic functions, too. A use that is in no program cannot be found: what a
//! library offers today stays public, and so does what a build command in a script exports.
//!
//! Every edit keeps the meaning of the programs under the rule of today. A module gets all its
//! `pub` at once, because the first one hides the other items. A `priv` goes only if the
//! declaration is private without it, which for methods and fields needs the new rule.
//!
//! The entry function `main` needs no `pub`: nothing calls it by its name from another module.

use super::syntax_fix::is_template;
use crate::ast::*;
use crate::check::{CheckResult, Diagnostic, check_module};
use crate::frontend::namespaces::{
    VisibilityRule, base_type, is_private, item_name, resolved_file_edges,
};
use crate::lexer::{Token, TokenKind};
use crate::parser::{arrays, parse_by, parse_with_tokens};
use crate::rewrite::{Edits, SourceChange, files_that_can_call, write_respelled};
use crate::workspace::{LoadedWorkspace, Sources, canonical, item_span, walk};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A declaration, by its file and where it starts.
type Use = (PathBuf, usize);

/// An item, a method, or a field.
struct Declaration {
    name: String,
    is_item: bool,
    /// A column, a field of a variant or a method of a trait: as visible as what it belongs to.
    follows: bool,
    /// Whether other modules can use it, and what it belongs to, today.
    is_public: bool,
    /// Whether it is private in itself today. Only a program with an error uses it then.
    is_hidden: bool,
    at: usize,
    line: usize,
    /// The `pub` or `priv` in front of it with the space after it, and whether it is `pub`.
    written: Option<(Range<usize>, bool)>,
    /// Where a `pub` goes.
    start: usize,
}

struct File {
    path: PathBuf,
    /// The same for the file of a library module and for its copy in the compiler.
    id: PathBuf,
    text: String,
    module: Module,
    declarations: Vec<Declaration>,
    /// Why everything that is public today stays so.
    keeps: Option<Keeps>,
    /// Whether it is neither a program nor a module of one. Then its own `pub`s stay.
    no_user: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Keeps {
    /// Programs somewhere else can use it.
    Library,
    /// A program that uses it has an error or is a template, so that not all of its uses are known.
    Unchecked,
}

/// Where a file without any user is used, if at all: a build command of some test or a prover.
const NO_USER: &str =
    "no `main`, and no program here imports it: write `pub` by hand for what a build exports";

/// The changes of one file, each with its line and the name of the declaration.
#[derive(Default)]
pub struct FileFix {
    pub path: PathBuf,
    pub old: String,
    pub new: String,
    pub added: Vec<(usize, String)>,
    pub removed: Vec<(usize, String)>,
    /// Each `priv` that has to stay until the new rule holds.
    pub kept: Vec<(usize, String)>,
    /// What gets a `pub` only because the file belongs to a library: nothing said before that it
    /// is for others, and no program here uses it.
    pub unsure: Vec<(usize, String)>,
}

pub struct Plan {
    pub files: Vec<FileFix>,
    /// The files with `NO_USER`.
    pub no_user: Vec<PathBuf>,
    /// The files that the plan does not cover, or not all uses of which are known.
    pub problems: Vec<(PathBuf, String)>,
}

/// The `id` of a module of the standard library.
fn embedded(name: &str) -> PathBuf {
    PathBuf::from(format!("<stdlib>/{name}"))
}

impl File {
    fn read(path: &Path, rule: VisibilityRule) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read it: {e}"))?;
        let problem = |e: crate::parser::ParseError| {
            let Span { line, col, .. } = e.span;
            format!("{line}:{col}: {}", e.message)
        };
        let (module, ranges) = parse_by(&text, rule).map_err(problem)?;
        let (_, tokens) = parse_with_tokens(&text).map_err(problem)?;
        // Not every library module has its name in its text.
        let in_library = path.parent().is_some_and(|dir| dir.ends_with("stdlib"));
        let name = path.file_stem().and_then(|name| name.to_str());
        let name = name.filter(|_| in_library).unwrap_or_default();
        let library = crate::stdlib::module_source(name);
        let is_library = library.is_some();
        if library.is_some_and(|library| library != text) {
            return Err("it is not the library module of this compiler: build it again".into());
        }
        Ok(Self {
            path: path.to_path_buf(),
            id: match is_library {
                true => embedded(name),
                false => canonical(path),
            },
            declarations: declarations(&text, &module, &ranges, &tokens),
            text,
            module,
            keeps: is_library.then_some(Keeps::Library),
            no_user: false,
        })
    }

    fn is_embedded(&self) -> bool {
        self.id.starts_with("<stdlib>")
    }
}

fn declarations(
    text: &str,
    module: &Module,
    ranges: &[Range<usize>],
    tokens: &[Token],
) -> Vec<Declaration> {
    let index = |at: usize| tokens.partition_point(|t| t.span.start < at);
    let declare = |name: String, span: Span, first: usize| {
        let is_pub = match &tokens[first].kind {
            TokenKind::Ident(word) if word == "pub" => Some(true),
            TokenKind::Ident(word) if word == "priv" => Some(false),
            _ => None,
        };
        let start = tokens[first].span.start;
        let written = is_pub.map(|is_pub| {
            let end = tokens[first].span.end;
            let rest = &text[end..];
            (start..end + rest.len() - rest.trim_start().len(), is_pub)
        });
        Declaration {
            name,
            is_item: false,
            follows: false,
            is_public: true,
            is_hidden: false,
            at: span.start,
            line: span.line,
            written,
            start,
        }
    };
    // What stands in front of a member is its own, because a member never follows a word.
    let member = |name: String, span: Span| {
        let at = index(span.start);
        let has_word = at > 0 && matches!(tokens[at - 1].kind, TokenKind::Ident(_));
        declare(name, span, at - usize::from(has_word))
    };
    let mut found = Vec::new();
    for (item, range) in module.items.iter().zip(ranges) {
        if arrays::generated(item) {
            continue;
        }
        let owner = match item {
            Item::Impl(im) => base_type(&im.target_ty),
            _ => item_name(item).unwrap_or_default(),
        };
        let is_public = !is_private(module, owner)
            || !(module.items.iter()).any(|item| item_name(item) == Some(owner));
        if item_name(item).is_some() {
            let mut first = index(range.start);
            if tokens[first].kind == TokenKind::Hash {
                let end = tokens[first..].iter();
                first += end.take_while(|t| t.kind != TokenKind::RBracket).count() + 1;
            }
            found.push(Declaration {
                is_item: true,
                is_public,
                is_hidden: !is_public,
                ..declare(owner.to_string(), item_span(item), first)
            });
        }
        let (fields, follows): (Vec<&FieldDef>, bool) = match item {
            Item::Struct(s) => (s.fields.iter().collect(), false),
            Item::Table(t) => (t.fields.iter().collect(), true),
            Item::Typestate(t) => (t.variants.iter().flat_map(|v| &v.fields).collect(), true),
            _ => (Vec::new(), false),
        };
        let fields = fields
            .into_iter()
            .map(|f| (&f.name, f.span, f.is_priv, follows));
        let methods = match item {
            Item::Impl(im) => im.methods.as_slice(),
            _ => &[],
        };
        let in_trait = matches!(item, Item::Impl(im) if !im.trait_name.is_empty());
        let methods = methods
            .iter()
            .map(|m| (&m.name, m.span, m.is_priv, in_trait));
        for (name, span, is_priv, follows) in fields.chain(methods) {
            found.push(Declaration {
                follows,
                is_public: is_public && !is_priv,
                is_hidden: is_priv,
                ..member(format!("{owner}.{name}"), span)
            });
        }
    }
    found
}

/// Notes what the modules of one program use of each other.
fn note_uses(ws: &LoadedWorkspace, res: &CheckResult, uses: &mut BTreeSet<Use>) {
    let id = |module: &str| match ws.files.get(module) {
        Some((path, _, _)) if !path.starts_with("<stdlib>") => path.clone(),
        _ => embedded(module),
    };
    let origin = |module: &str| match module.strip_prefix("<stdlib>/") {
        Some(name) => embedded(name),
        None => id(module),
    };
    uses.extend((res.foreign_uses.iter()).map(|(module, at)| (origin(module), *at)));

    let (entry, rest): (Vec<_>, Vec<_>) =
        (ws.files.iter()).partition(|(name, _)| **name == ws.entry_module);
    let items: Vec<(&String, &Item)> = rest
        .into_iter()
        .chain(entry)
        .flat_map(|(name, file)| file.2.items.iter().map(move |item| (name, item)))
        .collect();
    let edges = resolved_file_edges(&ws.entry_module, &ws.files, &ws.aliases);
    for ((user, _), targets) in items.iter().zip(&edges) {
        for (module, item) in targets.iter().map(|&nth| items[nth]) {
            if module != *user && item_name(item).is_some() {
                uses.insert((id(module), item_span(item).start));
            }
        }
    }
}

/// The names of the source files and the functions in each `axiom build` with `--export` that a
/// text below the folder has.
struct Exports(Vec<(Vec<String>, Vec<String>)>);

impl Exports {
    fn below(root: &Path) -> Result<Self, String> {
        const SCRIPTS: [&str; 8] = ["sh", "yml", "yaml", "md", "py", "js", "mjs", "toml"];
        let mut paths = Vec::new();
        walk(root, |entry| {
            let (path, name) = (entry.path(), entry.file_name());
            let Ok(kind) = entry.file_type() else {
                return false;
            };
            let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if kind.is_file() && (SCRIPTS.contains(&extension) || name == "Makefile") {
                paths.push(path);
            }
            let skipped = name == "target" || name == "node_modules" || name == ".git";
            kind.is_dir() && !skipped
        })?;
        let mut found = Vec::new();
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            for line in text.replace("\\\n", " ").lines() {
                let mut exports = line.split("--export").skip(1).peekable();
                if exports.peek().is_none() {
                    continue;
                }
                let names = exports.filter_map(|rest| {
                    let name = rest
                        .trim_start_matches(|c| !is_word(c))
                        .split(|c| !is_word(c));
                    name.map(String::from).next()
                });
                let names = names.collect();
                let sources = line
                    .split(|c| !is_word(c) && c != '.' && c != '-')
                    .filter(|word| word.ends_with(".ax"))
                    .map(String::from);
                found.push((sources.collect(), names));
            }
        }
        Ok(Self(found))
    }

    /// The functions that a command exports from the source file `path`.
    fn of(&self, path: &Path) -> BTreeSet<&String> {
        let name = path.file_name().and_then(|name| name.to_str());
        let of_file = |sources: &[String]| sources.iter().any(|s| Some(s.as_str()) == name);
        let commands = self.0.iter().filter(|(sources, _)| of_file(sources));
        commands.flat_map(|(_, names)| names).collect()
    }
}

/// Notes the functions `names` that a script exports from `ws`, and the fields that foreign code
/// gets with them.
fn exported(ws: &LoadedWorkspace, names: &BTreeSet<&String>, uses: &mut BTreeSet<Use>) {
    let (path, _, module) = ws.entry();
    let mut types = Vec::new();
    for item in &module.items {
        if let Item::Fn(f) = item
            && names.contains(&f.name)
        {
            uses.insert((canonical(path), f.span.start));
            let merged = ws.merged.items.iter().find_map(|item| match item {
                Item::Fn(other) if other.name == f.name => Some(other),
                _ => None,
            });
            let f = merged.unwrap_or(f);
            types.extend(f.params.iter().map(|p| p.ty.display()));
            types.push(f.ret_ty.display());
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(ty) = types.pop() {
        for name in ty.split(|c: char| !c.is_alphanumeric() && c != '_') {
            let found = ws.merged.items.iter().find_map(|item| match item {
                Item::Struct(s) if s.name == name => Some(s),
                _ => None,
            });
            let Some(s) = found.filter(|_| seen.insert(name.to_string())) else {
                continue;
            };
            let file = s.origin_module.as_ref().and_then(|m| ws.files.get(m));
            let Some((path, _, _)) = file.filter(|f| !f.0.starts_with("<stdlib>")) else {
                continue;
            };
            uses.extend(s.fields.iter().map(|f| (path.clone(), f.span.start)));
            types.extend(s.fields.iter().map(|f| f.ty.display()));
        }
    }
}

/// Whether programs in other places can import `path`: its package has no program of its own.
fn in_library_package(path: &Path, sources: &Sources) -> bool {
    let mut folders = path.ancestors().skip(1).take(4);
    let package = folders.find(|dir| dir.join("axiom.toml").is_file());
    package.is_some_and(|dir| sources.load(dir).is_ok_and(|ws| !has_main(&ws.entry().2)))
}

fn has_main(m: &Module) -> bool {
    m.items.iter().any(|item| item_name(item) == Some("main"))
}

/// The names in the imports of a text that need not be a program.
fn imports(text: &str) -> BTreeSet<String> {
    let imports = text
        .lines()
        .filter(|l| l.trim_start().starts_with("import "));
    let words = imports.flat_map(|line| line.split(|c: char| !c.is_alphanumeric() && c != '_'));
    words.map(String::from).collect()
}

/// The `.ax.in` files below `root`.
fn templates(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    walk(root, |entry| {
        let (path, name) = (entry.path(), entry.file_name());
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if kind.is_file() && is_template(&path) {
            found.push(path);
        }
        let skipped = name == "target" || name == "node_modules" || name == ".git";
        kind.is_dir() && !skipped
    })?;
    Ok(found)
}

/// A program with each module of the standard library, since a library file alone is not one.
fn whole_library() -> Result<LoadedWorkspace, String> {
    let imports = crate::stdlib::MODULES.iter();
    let imports: String = imports
        .map(|(name, _)| format!("import {name};\n"))
        .collect();
    Ok(Sources::link_text(&format!(
        "module whole_library\n{imports}"
    ))?)
}

/// The changes that prepare every source file below `root`, which follows `rule`.
pub fn plan(root: &Path, rule: VisibilityRule) -> Result<Plan, String> {
    if !root.is_dir() {
        return Err(format!(
            "'{}' is not a folder: `--visibility` needs every program that uses the modules",
            root.display()
        ));
    }
    let exports = Exports::below(root)?;
    let sources = Sources::disk().by(rule).with_old_syntax();
    let mut problems = Vec::new();
    let mut files = Vec::new();
    for path in files_that_can_call(root)? {
        match File::read(&path, rule) {
            Ok(file) => files.push(file),
            Err(e) => problems.push((path, e)),
        }
    }

    let mut programs = Vec::new();
    if files.iter().any(File::is_embedded) {
        programs.push((PathBuf::from("the standard library"), whole_library()?));
    }
    for file in files.iter().filter(|file| !file.is_embedded()) {
        match sources.load(&file.path) {
            Ok(ws) => programs.push((file.path.clone(), ws)),
            Err(e) => problems.push((file.path.clone(), e.message)),
        }
    }
    // A text with an error can use all of each module that it imports, and so can a template, whose
    // imports are in another folder.
    let templates = templates(root)?;
    let broken = problems.iter().map(|(path, _)| path).chain(&templates);
    let broken = broken.filter_map(|path| std::fs::read_to_string(path).ok());
    let in_broken: BTreeSet<String> = broken.flat_map(|text| imports(&text)).collect();
    // A program has all the modules that it imports in it, so these need no check of their own.
    let imported = |(path, ws): &(PathBuf, LoadedWorkspace)| {
        let of = ws.files.values().map(|file| file.0.clone());
        let own = canonical(path);
        of.filter(|file| *file != own).collect::<Vec<_>>()
    };
    let in_others: BTreeSet<PathBuf> = programs.iter().flat_map(imported).collect();
    let (covered, mut roots): (Vec<_>, Vec<_>) =
        (programs.into_iter()).partition(|(path, _)| in_others.contains(&canonical(path)));
    let mut seen: BTreeSet<PathBuf> = roots.iter().flat_map(imported).collect();
    for program in covered {
        // Only modules that import each other are in no program of `roots`.
        if seen.insert(canonical(&program.0)) {
            seen.extend(imported(&program));
            roots.push(program);
        }
    }

    let mut uses = BTreeSet::new();
    let mut unchecked: BTreeSet<PathBuf> = BTreeSet::new();
    let mut checked = Vec::new();
    for program @ (path, ws) in &roots {
        let res = check_module(&ws.merged);
        note_uses(ws, &res, &mut uses);
        if let Some(error) = res.diagnostics.iter().find(|d| d.severity == "ERROR") {
            let Diagnostic { code, message, .. } = error;
            problems.push((path.clone(), format!("[{code}] {message}")));
            unchecked.extend(imported(program));
        } else {
            checked.push((path, ws));
        }
    }
    let mut built = BTreeSet::new();
    for file in files.iter_mut().filter(|file| file.keeps.is_none()) {
        let names = exports.of(&file.path);
        if !names.is_empty()
            && let Ok(ws) = sources.load(&file.path)
        {
            exported(&ws, &names, &mut built);
        }
        if unchecked.contains(&file.id) || in_broken.contains(&file.module.name) {
            file.keeps = Some(Keeps::Unchecked);
        } else if !has_main(&file.module) {
            if in_library_package(&file.path, &sources) {
                file.keeps = Some(Keeps::Library);
            }
            file.no_user =
                file.keeps.is_none() && names.is_empty() && !in_others.contains(&file.id);
        }
    }

    let fixes: Vec<FileFix> = files
        .iter()
        .map(|file| fix(file, rule, &uses, &built))
        .collect::<Result<_, _>>()?;
    verify(rule, &files, &fixes, &checked)?;
    let no_user = files.iter().filter(|file| file.no_user);
    Ok(Plan {
        no_user: no_user.map(|file| file.path.clone()).collect(),
        files: fixes,
        problems,
    })
}

/// The changes of `file` for the `uses` by other modules and by what a command has `built`.
fn fix(
    file: &File,
    rule: VisibilityRule,
    uses: &BTreeSet<Use>,
    built: &BTreeSet<Use>,
) -> Result<FileFix, String> {
    let is_used = |d: &Declaration| {
        let place = (file.id.clone(), d.at);
        uses.contains(&place) && !d.is_hidden || built.contains(&place)
    };
    let wanted = |d: &Declaration| {
        let has_pub = matches!(d.written, Some((_, true)));
        let stays = has_pub && (d.is_item || file.no_user);
        !d.follows && (is_used(d) || file.keeps.is_some() && d.is_public || stays)
    };
    let gets_pub = (file.declarations.iter()).any(|d| d.is_item && wanted(d));
    let mut fix = FileFix {
        path: file.path.clone(),
        old: file.text.clone(),
        ..FileFix::default()
    };
    let mut edits = Vec::new();
    for d in &file.declarations {
        let place = || (d.line, d.name.clone());
        let wanted = wanted(d);
        match &d.written {
            None if wanted => {
                edits.push((d.start..d.start, "pub ".to_string()));
                fix.added.push(place());
                if file.keeps == Some(Keeps::Library) && !is_used(d) {
                    fix.unsure.push(place());
                }
            }
            Some((range, true)) if !wanted => {
                edits.push((range.clone(), String::new()));
                fix.removed.push(place());
            }
            Some((range, false)) => {
                // The compiler links library modules without an import. Then only the `priv` of a
                // function keeps a program from calling it.
                let is_private_without = d.is_item && gets_pub && !file.is_embedded();
                if rule == VisibilityRule::PrivateByDefault || is_private_without {
                    edits.push((range.clone(), String::new()));
                    fix.removed.push(place());
                } else {
                    fix.kept.push(place());
                }
            }
            _ => {}
        }
    }
    fix.new = Edits::apply_ranges(&file.text, edits)?;
    Ok(fix)
}

/// An error unless each program of `checked` stays the same with `fixes`, and is also right under
/// the new rule.
fn verify(
    rule: VisibilityRule,
    files: &[File],
    fixes: &[FileFix],
    checked: &[(&PathBuf, &LoadedWorkspace)],
) -> Result<(), String> {
    let mut sources = Sources::disk().by(rule).with_old_syntax();
    for (file, fix) in files.iter().zip(fixes) {
        let refuse = |why: &str| Err(format!("'{}' would change: {why}", file.path.display()));
        if !file.is_embedded() {
            sources.insert(&file.path, fix.new.clone());
            continue;
        }
        // The compiler links only its own text of a library module.
        for after in [rule, VisibilityRule::PrivateByDefault] {
            let (module, ranges) = parse_by(&fix.new, after).map_err(|e| e.message)?;
            let (_, tokens) = parse_with_tokens(&fix.new).map_err(|e| e.message)?;
            let new = declarations(&fix.new, &module, &ranges, &tokens);
            for (old, new) in file.declarations.iter().zip(&new) {
                if old.is_public && !new.is_public {
                    return refuse(&format!("`{}` would be private", old.name));
                }
            }
        }
    }
    let new_rule = sources.clone().by(VisibilityRule::PrivateByDefault);
    for (path, old) in checked {
        let refuse = |why: String| Err(format!("'{}' would change: {why}", path.display()));
        if !path.is_file() {
            // The program of `whole_library`, which no edit changes.
            continue;
        }
        let new = sources.load(path).map_err(|e| e.message)?;
        if !crate::fmt::same_program(
            &without_visibility(&old.merged, rule),
            &without_visibility(&new.merged, rule),
        ) {
            return refuse("a name would mean something else".into());
        }
        let new = new_rule.load(path).map_err(|e| e.message)?;
        let res = check_module(&new.merged);
        if let Some(d) = res.diagnostics.iter().find(|d| d.severity == "ERROR") {
            return refuse(format!("under the new rule [{}] {}", d.code, d.message));
        }
    }
    Ok(())
}

/// `m` without what the edits may change: under the rule of today, members stay as they are.
fn without_visibility(m: &Module, rule: VisibilityRule) -> Module {
    let mut m = m.clone();
    let members = rule == VisibilityRule::PrivateByDefault;
    for item in &mut m.items {
        match item {
            Item::Fn(f) => f.is_priv = false,
            Item::ExternFn(f) => f.is_priv = false,
            Item::Struct(s) if members => s.fields.iter_mut().for_each(|f| f.is_priv = false),
            Item::Impl(im) if members || !im.trait_name.is_empty() => {
                im.methods.iter_mut().for_each(|f| f.is_priv = false)
            }
            _ => {}
        }
    }
    m
}

/// Runs `axiom fix --visibility` for a folder. Returns the report and whether all files are
/// covered.
pub(crate) fn run(root: &Path, write: bool, json: bool) -> Result<(String, bool), String> {
    let plan = plan(root, VisibilityRule::CURRENT)?;
    if write {
        let changes: Vec<_> = plan
            .files
            .iter()
            .map(|f| SourceChange {
                path: &f.path,
                old: &f.old,
                new: &f.new,
            })
            .collect();
        write_respelled(&changes)?;
    }
    let done = plan.problems.is_empty();
    let report = if json {
        render_json(&plan, write, done)
    } else {
        render_human(&plan, write)
    };
    Ok((report, done))
}

fn render_json(plan: &Plan, written: bool, done: bool) -> String {
    let places = |list: &[(usize, String)]| -> Value {
        let places = list.iter();
        places
            .map(|(line, name)| json!({"line": line, "name": name}))
            .collect()
    };
    let files: Vec<Value> = plan
        .files
        .iter()
        .map(|f| {
            json!({
                "file": f.path.display().to_string(),
                "changed": f.old != f.new,
                "added": places(&f.added),
                "removed": places(&f.removed),
                "kept_priv": places(&f.kept),
                "unsure": places(&f.unsure),
                "fixed_source": f.new,
            })
        })
        .collect();
    let problems: Vec<Value> = plan
        .problems
        .iter()
        .map(|(path, message)| json!({"file": path.display().to_string(), "message": message}))
        .collect();
    let no_user = plan.no_user.iter().map(|path| path.display().to_string());
    let no_user: Vec<String> = no_user.collect();
    format!(
        "{}\n",
        json!({
            "complete": done,
            "written": written,
            "files": files,
            "no_user": no_user,
            "problems": problems,
        })
    )
}

fn render_human(plan: &Plan, written: bool) -> String {
    let total = |list: fn(&FileFix) -> &Vec<(usize, String)>| -> usize {
        plan.files.iter().map(|f| list(f).len()).sum()
    };
    let changed = plan.files.iter().filter(|f| f.old != f.new).count();
    let mut out = format!(
        "=== Axiom Visibility Fix: {} `pub` added, {} word(s) removed in {changed} of {} file(s) ===\n",
        total(|f| &f.added),
        total(|f| &f.removed),
        plan.files.len()
    );
    for f in plan.files.iter().filter(|f| f.old != f.new) {
        let (added, removed) = (f.added.len(), f.removed.len());
        out += &format!("  +{added:<4} -{removed:<4} {}\n", f.path.display());
    }
    type List = fn(&FileFix) -> &Vec<(usize, String)>;
    let lists: [(&str, List); 2] = [
        (
            "`priv` that has to stay until the default is private",
            |f| &f.kept,
        ),
        (
            "Gets `pub` only because a library offers it today: no module here imports it",
            |f| &f.unsure,
        ),
    ];
    for (title, list) in lists {
        if total(list) == 0 {
            continue;
        }
        out += &format!("\n[{title}: {}]\n", total(list));
        for f in &plan.files {
            let places = list(f).iter();
            out.extend(
                places.map(|(line, name)| format!("  {}:{line}: {name}\n", f.path.display())),
            );
        }
    }
    if !plan.no_user.is_empty() {
        out += &format!("\n[{NO_USER}]\n");
        let paths = plan.no_user.iter();
        out.extend(paths.map(|path| format!("  {}\n", path.display())));
    }
    if !plan.problems.is_empty() {
        out += "\n[Not all uses are known, because of errors in]\n";
        let problems = plan.problems.iter();
        out.extend(problems.map(|(path, e)| format!("  ✗ {}: {e}\n", path.display())));
    }
    if !written && changed > 0 {
        out += "(pass `--write` to change the files)\n";
    }
    out
}
