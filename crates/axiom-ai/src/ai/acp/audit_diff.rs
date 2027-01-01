//! `axiom audit-diff`: whether a new version keeps everything that a person has approved.
//!
//! What counts as a change is not picked by hand. A declaration is compared as a whole, by the
//! `Hash` of its syntax tree. A module and a function are taken apart without `..` and an item is
//! matched without `_`, so a new field or a new kind of item does not compile until it has a
//! place here.
//!
//! Neither printed text nor the text of a name decides anything. A new item can take over a name
//! without a change of the code that uses it, so all trees are compared with each name resolved
//! (`Version`).

use super::analyze_module;
use crate::ast::*;
use crate::backend::worker::{self, Running, Worker};
use crate::fmt::{self, same_meaning};
use crate::frontend::fn_key::visit_strings;
use crate::frontend::namespaces::{is_private, item_name, merge_namespaced_modules_with_aliases};
use crate::frontend::workspace::{
    LoadedWorkspace, SourceFile, Sources, load_workspace, parse_import_spec, walk_ax_files,
};
use crate::json;
use crate::mem_profile::{MemProfileReport, profile_memory_module};
use crate::parser::{align_temporaries, parse_module};
use crate::smt::VerifyStatus;
use crate::smt::index::{Node, walk_block};
use crate::synth::strength;
use crate::verify::expr_ty::base_name;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One detected violation of the 5% Human Axiom surface between an old and new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxiomViolation {
    pub symbol: String,
    pub kind: String,
    pub detail: String,
}

/// What came of a measurement. One that was asked for and did not happen is not a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    NotRequested,
    Measured,
    NotMeasured(String),
}

impl Gate {
    fn is_open(&self) -> bool {
        !matches!(self, Gate::NotMeasured(_))
    }

    fn to_text(&self) -> String {
        match self {
            Gate::NotRequested => "NOT_REQUESTED".into(),
            Gate::Measured => "MEASURED".into(),
            Gate::NotMeasured(reason) => format!("NOT_MEASURED: {reason}"),
        }
    }
}

/// Machine-auditable Axiom Lock diff report comparing two revisions of a program.
/// Passes ONLY when zero axioms were weakened/escalated, Tier 0 is clean, no Tier 1
/// proof fails, no previously `PROVEN` function regressed in proof status, and every
/// measurement that was asked for took place.
#[derive(Debug, Clone)]
pub struct AuditDiffReport {
    pub contract_strength: Option<Vec<strength::Assessment>>,
    pub old_module: String,
    pub new_module: String,
    pub passed: bool,
    pub verdict: String, // "AXIOM_LOCK_PASS" | "AXIOM_LOCK_VIOLATED"
    pub axiom_violations: Vec<AxiomViolation>,
    pub proof_regressions: Vec<String>,
    pub mem_status: Gate,
    pub perf_status: Gate,
    pub mem_regressions: Vec<String>,
    pub perf_regressions: Vec<String>,
    pub fns_body_changed: Vec<String>,
    pub tier0_errors: usize,
    pub tier0_diagnostics: Vec<String>,
    pub tier1_proven: usize,
    pub tier1_failed: usize,
    pub tier1_fallback: usize,
    pub tier1_unchecked: usize,
}

/// What a message calls a kind of declaration, and the codes for a removed and a changed one.
type Kind = [&'static str; 3];
const STRUCT: Kind = ["struct", "STRUCT_REMOVED", "STRUCT_SCHEMA_CHANGED"];
const TABLE: Kind = ["table", "TABLE_REMOVED", "TABLE_SCHEMA_CHANGED"];
const TYPESTATE: Kind = ["typestate/enum", "TYPESTATE_REMOVED", "TYPESTATE_CHANGED"];
const REFINEMENT: Kind = ["refinement", "REFINEMENT_REMOVED", "REFINEMENT_CHANGED"];
const EFFECT: Kind = ["effect", "EFFECT_REMOVED", "EFFECT_CHANGED"];
const EXTERN: Kind = ["extern fn", "FFI_SURFACE_REMOVED", "FFI_SURFACE_CHANGED"];
const TRAIT: Kind = ["trait", "TRAIT_REMOVED", "TRAIT_CHANGED"];
const TEST: Kind = ["test", "TEST_REMOVED", "TEST_CHANGED"];

/// `item` without its module and its visibility, which are compared on their own.
fn plain(item: &Item) -> Item {
    let mut item = item.clone();
    let plain_fn = |f: &mut FnDef| {
        f.origin_module = None;
        f.is_priv = false;
    };
    match &mut item {
        Item::Struct(s) => s.origin_module = None,
        Item::TypeAlias(t) => t.origin_module = None,
        Item::Fn(f) => plain_fn(f),
        Item::ExternFn(f) => {
            f.origin_module = None;
            f.is_priv = false;
        }
        Item::Impl(i) => i.methods.iter_mut().for_each(plain_fn),
        // Joining files can put the module in front of it.
        Item::Test(t) => t.name.clear(),
        Item::Table(_) | Item::Typestate(_) | Item::Effect(_) | Item::Trait(_) => {}
    }
    item
}

/// One version of the program, with its files joined as if an empty entry imported them all. So
/// each item of the user has a name of its own that starts with its file, and no variable, field
/// or import can look like it. The merge that runs keeps the short names of the entry.
struct Version<'a> {
    ws: &'a LoadedWorkspace,
    joined: Module,
    source: SourceNames,
}

/// One file of a version.
struct Part<'v> {
    /// Empty for the entry, so that it may get another name.
    name: &'v str,
    path: &'v Path,
    module: &'v Module,
    joined: &'v [Item],
    /// The items of the program that runs.
    merged: &'v [Item],
}

impl<'a> Version<'a> {
    fn new(ws: &'a LoadedWorkspace, mut files: BTreeMap<String, SourceFile>) -> Self {
        let nothing = Module {
            name: String::new(),
            imports: Vec::new(),
            items: Vec::new(),
            public_symbols: BTreeSet::new(),
            private_symbols: BTreeSet::new(),
            pure_modules: BTreeSet::new(),
            visibility_violations: Vec::new(),
        };
        files.insert(String::new(), (PathBuf::new(), String::new(), nothing));
        let mut version = Version {
            ws,
            joined: merge_namespaced_modules_with_aliases("", &files, &ws.aliases),
            source: SourceNames(BTreeMap::new()),
        };
        let mut names = BTreeMap::new();
        for file in version.parts() {
            for (written, joined) in file.module.items.iter().zip(file.joined) {
                if let (Some(written), Some(joined)) = (item_name(written), item_name(joined)) {
                    // Some items of the standard library keep a name that a variable can have, too.
                    if written != joined {
                        names.insert(joined.to_string(), label(file.name, written));
                    }
                }
            }
        }
        version.source = SourceNames(names);
        version
    }

    fn parts(&self) -> Vec<Part<'_>> {
        // A merge keeps the items of a file together and puts the entry last.
        let is_entry = |name: &str| name == self.ws.entry_module;
        let (entry, others): (Vec<_>, Vec<_>) =
            self.ws.files.iter().partition(|(name, _)| is_entry(name));
        let mut rest = self.ws.merged.items.as_slice();
        let mut merged = BTreeMap::new();
        for (name, (_, _, module)) in others.into_iter().chain(entry) {
            let (items, after) = rest.split_at(module.items.len());
            merged.insert(name, items);
            rest = after;
        }
        let mut rest = self.joined.items.as_slice();
        let files = self.ws.files.iter().map(|(name, (path, _, module))| {
            let (joined, after) = rest.split_at(module.items.len());
            rest = after;
            Part {
                name: if is_entry(name) { "" } else { name },
                path,
                module,
                joined,
                merged: merged[name],
            }
        });
        files.collect()
    }

    /// The files of the user. The standard library comes with the compiler.
    fn files(&self) -> BTreeMap<&str, File<'_>> {
        let files = self.parts().into_iter();
        files
            .filter(|f| !f.path.starts_with("<stdlib>"))
            .map(|f| (f.name, File::new(self, &f)))
            .collect()
    }

    fn in_source<'v, T>(&'v self, part: &'v T) -> InSource<'v, T> {
        InSource(part, &self.source)
    }

    /// The imports of `m`. One that binds a module with another name says so.
    fn imports(&self, m: &Module) -> BTreeSet<String> {
        let import = |spec: &String| {
            let (path, _) = parse_import_spec(spec);
            let target = self.ws.aliases.get(&(m.name.clone(), path.to_string()));
            match target {
                Some(entry) if *entry == self.ws.entry_module => format!("{spec} (the entry)"),
                Some(target) if path.rsplit("::").next() != Some(target) => {
                    format!("{spec} (module {target})")
                }
                _ => spec.clone(),
            }
        };
        m.imports.iter().map(import).collect()
    }
}

struct Function<'v> {
    /// With the names of the joined version.
    def: &'v FnDef,
    /// Its name in a proof of the program that runs.
    proof: String,
}

struct Impl<'v> {
    /// The type, without its arguments, as a label.
    owner: String,
    /// The type parameters of each block. A set, because the methods of a type may stand in one
    /// block or in more.
    type_params: BTreeSet<&'v [String]>,
}

/// What one file declares.
#[derive(Default)]
struct File<'v> {
    imports: BTreeSet<String>,
    pure: bool,
    /// Whether each top-level name and each `Type.method` is private.
    private: BTreeMap<String, bool>,
    declarations: BTreeMap<(Kind, &'v str), Vec<&'v Item>>,
    /// By trait and type.
    impls: BTreeMap<(String, String), Impl<'v>>,
    /// A method has the name `Type.method`, as in a proof.
    functions: BTreeMap<String, Vec<Function<'v>>>,
    capabilities: BTreeSet<String>,
}

impl<'v> File<'v> {
    fn new(version: &'v Version, part: &Part<'v>) -> Self {
        let source = &version.source;
        let Module {
            name,
            imports: _, // `Version::imports`
            items,
            public_symbols: _,
            private_symbols: _,
            pure_modules,
            // Each one is a Tier 0 error.
            visibility_violations: _,
        } = part.module;
        let mut file = File {
            imports: version.imports(part.module),
            pure: pure_modules.contains(name),
            ..File::default()
        };
        // A type of this file has its short name here.
        let short = |ty: &str| {
            let ty = source.restore(ty);
            let own = ty.strip_prefix(&label(part.name, ""));
            own.map_or(ty.clone(), String::from)
        };
        for ((written, joined), merged) in items.iter().zip(part.joined).zip(part.merged) {
            let (kind, name) = match written {
                Item::Struct(s) => (STRUCT, &s.name),
                Item::Table(t) => (TABLE, &t.name),
                Item::Typestate(t) => (TYPESTATE, &t.name),
                Item::TypeAlias(t) => (REFINEMENT, &t.name),
                Item::Effect(e) => (EFFECT, &e.name),
                Item::ExternFn(f) => (EXTERN, &f.name),
                Item::Trait(t) => (TRAIT, &t.name),
                Item::Test(t) => (TEST, &t.name),
                Item::Fn(f) => {
                    // Whoever runs the program calls it.
                    let is_main = part.name.is_empty() && f.name == "main";
                    let is_private = is_private(part.module, &f.name) && !is_main;
                    file.private.insert(f.name.clone(), is_private);
                    if let (Item::Fn(def), Item::Fn(merged)) = (joined, merged) {
                        file.add_function(source, f.name.clone(), def, merged.name.clone());
                    }
                    continue;
                }
                Item::Impl(_) => {
                    if let (Item::Impl(joined), Item::Impl(merged)) = (joined, merged) {
                        let ty = short(&joined.target_ty);
                        let impls = file
                            .impls
                            .entry((source.restore(&joined.trait_name), ty.clone()));
                        let blocks = impls.or_insert_with(|| Impl {
                            owner: source.restore(base_name(&joined.target_ty)),
                            type_params: BTreeSet::new(),
                        });
                        blocks.type_params.insert(&joined.type_params);
                        for (def, method) in joined.methods.iter().zip(&merged.methods) {
                            let name = format!("{ty}.{}", def.name);
                            file.private.insert(name.clone(), def.is_priv);
                            let proof = format!("{}.{}", merged.target_ty, method.name);
                            file.add_function(source, name, def, proof);
                        }
                    }
                    continue;
                }
            };
            if kind != TEST {
                file.private
                    .insert(name.clone(), is_private(part.module, name));
            }
            let namesakes = file.declarations.entry((kind, name)).or_default();
            namesakes.push(joined);
        }
        file
    }

    fn add_function(&mut self, source: &SourceNames, name: String, def: &'v FnDef, proof: String) {
        self.capabilities.extend(source.restore_all(&def.uses));
        let namesakes = self.functions.entry(name).or_default();
        namesakes.push(Function { def, proof });
    }

    /// Whether no other file can name it. A method of a private type is private too.
    fn is_private(&self, name: &str) -> bool {
        let private = |name: &str| self.private.get(name) == Some(&true);
        let owner = name.rsplit_once('.').map(|(owner, _)| base_name(owner));
        private(name) || owner.is_some_and(private)
    }
}

fn label(file: &str, symbol: &str) -> String {
    match file {
        "" => symbol.to_string(),
        _ => format!("{file}::{symbol}"),
    }
}

/// The name of each item in the source, by its name in the joined version.
struct SourceNames(BTreeMap<String, String>);

impl SourceNames {
    /// `text` with the source name of each item in it.
    fn restore(&self, text: &str) -> String {
        self.replace(text, "")
    }

    fn print_expr(&self, expr: &Expr) -> String {
        fmt::rename_expr(&fmt::format_expr(expr), &mut |name| {
            self.0.get(name).cloned()
        })
    }

    fn restore_all(&self, names: &[String]) -> Vec<String> {
        names.iter().map(|name| self.restore(name)).collect()
    }

    /// `restore` with `mark` after each source name.
    fn replace(&self, text: &str, mark: &str) -> String {
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let mut restored = String::with_capacity(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            let (word, after) = rest.split_at(rest.find(|c| !is_name(c)).unwrap_or(rest.len()));
            match self.0.get(word) {
                Some(name) => restored.extend([name.as_str(), mark]),
                None => restored.push_str(word),
            }
            let (between, after) = after.split_at(after.find(is_name).unwrap_or(after.len()));
            restored.push_str(between);
            rest = after;
        }
        restored
    }
}

/// A part of a joined version that hashes with the names in the source, so two versions can be
/// compared.
struct InSource<'v, T>(&'v T, &'v SourceNames);

impl<T> Clone for InSource<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for InSource<'_, T> {}

impl<T: Hash> Hash for InSource<'_, T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(&mut RestoringHasher(state, self.1));
    }
}

struct RestoringHasher<'a, H>(&'a mut H, &'a SourceNames);

impl<H: Hasher> Hasher for RestoringHasher<'_, H> {
    fn finish(&self) -> u64 {
        self.0.finish()
    }

    fn write(&mut self, bytes: &[u8]) {
        match std::str::from_utf8(bytes) {
            // The mark keeps an item apart from a literal with the text of its source name.
            Ok(text) => self.0.write(self.1.replace(text, "\0").as_bytes()),
            Err(_) => self.0.write(bytes),
        }
    }

    // Numbers do not go through `write`, which only sees text.
    fn write_u8(&mut self, n: u8) {
        self.0.write_u8(n);
    }

    fn write_u32(&mut self, n: u32) {
        self.0.write_u32(n);
    }

    fn write_u64(&mut self, n: u64) {
        self.0.write_u64(n);
    }

    fn write_u128(&mut self, n: u128) {
        self.0.write_u128(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.0.write_usize(n);
    }
}

/// Every name in a string of the syntax tree. `Vec<geo::Point>` names `geo::Point`, `geo` and
/// `Point`. A string that only looks like a name costs at most a needless question.
fn names_in(text: &str, found: &mut BTreeSet<String>) {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let is_path = |c: char| is_name(c) || c == ':' || c == '.';
    let parts = text
        .split(|c| !is_path(c))
        .chain(text.split(|c| !is_name(c)));
    found.extend(parts.filter(|p| !p.is_empty()).map(String::from));
}

/// One thing that a contract can reach: a declaration, or one method with its `impl`.
struct Definition {
    /// Its name in the source.
    label: String,
    item: Item,
    mentions: BTreeSet<String>,
}

/// What each name of a joined version means.
struct Definitions<'v> {
    version: &'v Version<'v>,
    all: Vec<Definition>,
    by_name: BTreeMap<String, Vec<usize>>,
}

impl<'v> Definitions<'v> {
    fn new(version: &'v Version<'v>) -> Self {
        let mut defs = Definitions {
            version,
            all: Vec::new(),
            by_name: BTreeMap::new(),
        };
        for item in &version.joined.items {
            match plain(item) {
                Item::Impl(whole) => {
                    for method in &whole.methods {
                        // Code reaches a method by its name. Only `Drop` runs without being named.
                        let name = match whole.trait_name.as_str() {
                            "Drop" => base_name(&whole.target_ty),
                            _ => &method.name,
                        };
                        let label = format!("{}.{}", whole.target_ty, method.name);
                        let one = ImplDef {
                            methods: vec![method.clone()],
                            ..whole.clone()
                        };
                        defs.add(&label, vec![name.to_string()], Item::Impl(one));
                    }
                }
                item => {
                    let Some(name) = item_name(&item).map(String::from) else {
                        continue;
                    };
                    let mut names = vec![name.clone()];
                    if let Item::Effect(e) = &item {
                        names.extend(e.ops.iter().map(|op| op.name.clone()));
                    }
                    if let Item::Trait(t) = &item {
                        names.extend(t.methods.iter().map(|f| f.name.clone()));
                    }
                    defs.add(&name, names, item);
                }
            }
        }
        defs
    }

    fn add(&mut self, label: &str, names: Vec<String>, item: Item) {
        for name in names {
            self.by_name.entry(name).or_default().push(self.all.len());
        }
        let mut mentions = BTreeSet::new();
        visit_strings(&item, |text| names_in(text, &mut mentions));
        self.all.push(Definition {
            label: self.version.source.restore(label),
            item,
            mentions,
        });
    }

    fn by_label(&self) -> BTreeMap<&str, Vec<InSource<'_, Item>>> {
        let mut found: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for def in &self.all {
            let items: &mut Vec<_> = found.entry(def.label.as_str()).or_default();
            items.push(InSource(&def.item, &self.version.source));
        }
        found
    }

    fn has(&self, label: &str) -> bool {
        self.all.iter().any(|def| def.label == label)
    }

    /// The labels of all definitions on which the meaning of `conditions` depends.
    fn behind(&self, conditions: &[InSource<Expr>]) -> BTreeSet<&str> {
        let mut names = BTreeSet::new();
        for condition in conditions {
            visit_strings(condition.0, |text| names_in(text, &mut names));
        }
        let mut seen = BTreeSet::new();
        let mut open = vec![&names];
        while let Some(names) = open.pop() {
            for idx in names.iter().filter_map(|n| self.by_name.get(n)).flatten() {
                if seen.insert(*idx) {
                    open.push(&self.all[*idx].mentions);
                }
            }
        }
        let labels = seen.into_iter().map(|idx| self.all[idx].label.as_str());
        labels.collect()
    }
}

fn all_same<T: Hash>(old: &[T], new: &[T]) -> bool {
    old.len() == new.len() && old.iter().zip(new).all(|(a, b)| same_meaning(a, b))
}

/// The expressions of a part of a version.
type Exprs<'v> = Vec<InSource<'v, Expr>>;

/// The expressions of `these` that have an equal one of their own in `others`, and those that have
/// none.
fn split_equal<'e>(these: &Exprs<'e>, others: &Exprs) -> (Exprs<'e>, Exprs<'e>) {
    let mut left = others.clone();
    these.iter().partition(|e| {
        let at = left.iter().position(|other| same_meaning(*e, other));
        at.map(|at| left.swap_remove(at)).is_some()
    })
}

fn without_equal<'e>(these: &Exprs<'e>, others: &Exprs) -> Exprs<'e> {
    split_equal(these, others).1
}

fn print_all(exprs: &Exprs) -> String {
    let print = |e: &InSource<Expr>| e.1.print_expr(e.0);
    exprs.iter().map(print).collect::<Vec<_>>().join("; ")
}

fn added<'s>(old: &[String], new: &'s [String]) -> Vec<&'s str> {
    let new = new.iter().filter(|n| !old.contains(n));
    new.map(String::as_str).collect()
}

/// The places in a body that a reviewer relies on.
#[derive(Default)]
struct BodyFacts<'v> {
    declassified: Exprs<'v>,
    sanitized: Exprs<'v>,
    asserts: Exprs<'v>,
    invariants: Exprs<'v>,
    decreases: Exprs<'v>,
    remote_calls: BTreeMap<&'static str, usize>,
}

impl<'v> BodyFacts<'v> {
    fn new(version: &'v Version, body: &'v Block) -> Self {
        let mut facts = BodyFacts::default();
        walk_block(body, &mut |node| match node {
            Node::Expr(e @ Expr::Declassify { .. }) => {
                facts.declassified.push(version.in_source(e))
            }
            Node::Expr(e @ Expr::Sanitize { .. }) => facts.sanitized.push(version.in_source(e)),
            Node::Expr(e @ Expr::Call { callee, .. })
                if matches!(callee.as_str(), "assert" | "assert_eq") =>
            {
                facts.asserts.push(version.in_source(e));
            }
            Node::Expr(Expr::TierRpc { tier, .. }) => {
                *facts.remote_calls.entry(tier.as_str()).or_default() += 1;
            }
            Node::Stmt(Stmt::While {
                invariants,
                decreases,
                ..
            }) => {
                let invariants = invariants.iter().map(|e| version.in_source(e));
                facts.invariants.extend(invariants);
                let decreases = decreases.iter().map(|e| version.in_source(e));
                facts.decreases.extend(decreases);
            }
            _ => {}
        });
        facts
    }
}

struct Comparison<'v> {
    old: Definitions<'v>,
    new: Definitions<'v>,
    /// The labels whose definitions are not the same in both versions.
    changed: BTreeSet<String>,
    violations: Vec<AxiomViolation>,
    bodies_changed: Vec<String>,
    /// The new name in a proof of each function that is in both versions, by the old one.
    proofs: BTreeMap<String, String>,
}

impl<'v> Comparison<'v> {
    fn new(old: &'v Version, new: &'v Version) -> Self {
        let (old, new) = (Definitions::new(old), Definitions::new(new));
        let (old_items, new_items) = (old.by_label(), new.by_label());
        let labels = old_items.keys().chain(new_items.keys());
        let changed = labels.filter(
            |label| match (old_items.get(*label), new_items.get(*label)) {
                (Some(old), Some(new)) => !all_same(old, new),
                _ => true,
            },
        );
        let changed = changed.map(|label| label.to_string()).collect();
        Comparison {
            old,
            new,
            changed,
            violations: Vec::new(),
            bodies_changed: Vec::new(),
            proofs: BTreeMap::new(),
        }
    }

    /// Whether a part of the old version is the same as one of the new version, with each name
    /// resolved. The text alone says nothing.
    fn same<T: Hash>(&self, old: &T, new: &T) -> bool {
        let (old_names, new_names) = (&self.old.version.source, &self.new.version.source);
        same_meaning(&InSource(old, old_names), &InSource(new, new_names))
    }

    /// Whether the function with the name `proof` in the old proofs has no new version.
    fn is_gone(&self, proof: &str) -> bool {
        let name = self.old.version.source.restore(proof);
        self.old.has(&name) && !self.new.has(&name)
    }

    fn report(&mut self, symbol: &str, kind: &str, detail: String) {
        self.violations.push(AxiomViolation {
            symbol: symbol.into(),
            kind: kind.into(),
            detail,
        });
    }

    /// The conditions that are in both versions say something else when a definition behind them
    /// changes.
    fn meaning(&mut self, symbol: &str, what: &str, old: &Exprs, new: &Exprs) {
        let (was, is) = (split_equal(old, new).0, split_equal(new, old).0);
        let mut reached = self.old.behind(&was);
        reached.append(&mut self.new.behind(&is));
        reached.retain(|label| self.changed.contains(*label));
        if !reached.is_empty() {
            let changed = reached.into_iter().collect::<Vec<_>>().join(", ");
            let detail = format!("the {what} depends on changed definition(s): {changed}");
            self.report(symbol, "CONTRACT_HELPER_CHANGED", detail);
        }
    }

    fn module(&mut self, name: &str, old: &File, new: &File) {
        if old.pure && !new.pure {
            let detail = format!("`pure module {name}` guarantee was dropped");
            self.report(name, "PURITY_DROPPED", detail);
        }
        if old.imports != new.imports {
            let removed: Vec<_> = old.imports.difference(&new.imports).collect();
            let added: Vec<_> = new.imports.difference(&old.imports).collect();
            let detail = format!("imports changed (removed: {removed:?}, added: {added:?})");
            self.report(name, "IMPORTS_CHANGED", detail);
        }
    }

    fn file(&mut self, name: &str, old: &File<'v>, new: &File<'v>) {
        let label = |symbol: &str| label(name, symbol);
        for (symbol, was_private) in &old.private {
            if new.private.get(symbol).is_some_and(|is| is != was_private) {
                let change = if *was_private {
                    "private -> public"
                } else {
                    "public -> private"
                };
                let detail = format!("visibility changed ({change})");
                self.report(&label(symbol), "VISIBILITY_CHANGED", detail);
            }
        }
        self.declarations(&label, old, new);
        self.impls(&label, old, new);
        self.functions(&label, old, new);
    }

    fn declarations(&mut self, label: &impl Fn(&str) -> String, old: &File, new: &File) {
        for (key, was) in &old.declarations {
            let (kind @ [what, removed, changed], name) = *key;
            let symbol = match kind {
                TEST => label(&format!("test::{name}")),
                _ => label(name),
            };
            let Some(is) = new.declarations.get(key) else {
                // Stored data outlives the code, so a table is never only a detail of its file. A
                // test can have the name of a private item.
                if kind == TABLE || kind == TEST || !old.is_private(name) {
                    self.report(&symbol, removed, format!("{what} `{name}` was removed"));
                } else if new.private.contains_key(name) {
                    let detail = format!("{what} `{name}` became another kind of item");
                    self.report(&symbol, changed, detail);
                }
                continue;
            };
            let all = |items: &[&Item]| items.iter().map(|i| plain(i)).collect::<Vec<_>>();
            let (old_version, new_version) = (self.old.version, self.new.version);
            if !self.same(&all(was), &all(is)) {
                let print = |version: &Version, item: &RefinementTypeDef| {
                    let ty = version.source.restore(&item.base_ty.display());
                    let predicate = version.source.print_expr(&item.predicate);
                    format!("`{ty} where {predicate}`")
                };
                let detail = match (was[0], is[0]) {
                    (Item::TypeAlias(was), Item::TypeAlias(is)) => format!(
                        "refinement `{name}` changed from {} to {}",
                        print(old_version, was),
                        print(new_version, is)
                    ),
                    (Item::Table(_), _) => format!(
                        "table `{name}` tier/durability/columns changed (may alter Secret/policy guarantees)"
                    ),
                    _ => format!("{what} `{name}` changed"),
                };
                self.report(&symbol, changed, detail);
            }
            for (was, is) in was.iter().zip(is) {
                if let (Item::TypeAlias(was), Item::TypeAlias(is)) = (was, is) {
                    let was = vec![old_version.in_source(&was.predicate)];
                    let is = vec![new_version.in_source(&is.predicate)];
                    self.meaning(&symbol, "refinement predicate", &was, &is);
                }
            }
        }
        for key @ (kind, name) in new.declarations.keys() {
            if *kind == EXTERN && !old.declarations.contains_key(key) {
                let detail =
                    format!("new `extern fn {name}` added (requires human zero-trust audit)");
                self.report(&label(name), "FFI_SURFACE_ADDED", detail);
            }
        }
    }

    fn impls(&mut self, label: &impl Fn(&str) -> String, old: &File, new: &File) {
        let head = |trait_name: &str, ty: &str| match trait_name {
            "" => format!("impl {ty}"),
            _ => format!("impl {trait_name} for {ty}"),
        };
        for (key @ (trait_name, ty), was) in &old.impls {
            let head = head(trait_name, ty);
            match new.impls.get(key) {
                Some(is) if is.type_params != was.type_params => {
                    let detail = format!("the type parameters of `{head}` changed");
                    self.report(&label(ty), "IMPL_CHANGED", detail);
                }
                Some(_) => {}
                // The methods of an `impl` without a trait are functions here, and a type that
                // is gone is reported itself.
                None if trait_name.is_empty() => {}
                None if self.old.has(&was.owner) && !self.new.has(&was.owner) => {}
                None => {
                    let kind = match trait_name.as_str() {
                        "Drop" => "DROP_IMPL_REMOVED",
                        _ => "IMPL_REMOVED",
                    };
                    self.report(&label(ty), kind, format!("`{head}` was removed"));
                }
            }
        }
        for (key @ (trait_name, ty), is) in &new.impls {
            let is_new_type = self.new.has(&is.owner) && !self.old.has(&is.owner);
            if trait_name == "Drop" && !old.impls.contains_key(key) && !is_new_type {
                let head = head(trait_name, ty);
                let detail = format!("`{head}` was added, so code that did not change now runs it");
                self.report(&label(ty), "DROP_IMPL_ADDED", detail);
            }
        }
    }

    fn functions(&mut self, label: &impl Fn(&str) -> String, old: &File<'v>, new: &File<'v>) {
        for (name, was) in &old.functions {
            let symbol = label(name);
            let Some(is) = new.functions.get(name) else {
                if !old.is_private(name) {
                    let detail = format!("public function `{name}` was removed");
                    self.report(&symbol, "PUBLIC_FN_REMOVED", detail);
                }
                continue;
            };
            if was.len() != is.len() {
                let detail = format!("{} definition(s) became {}", was.len(), is.len());
                self.report(&symbol, "SIGNATURE_CHANGED", detail);
                continue;
            }
            for (was, is) in was.iter().zip(is) {
                self.proofs.insert(was.proof.clone(), is.proof.clone());
                self.function(&symbol, was, is);
            }
        }
        for (name, is) in &new.functions {
            if old.functions.contains_key(name) {
                continue;
            }
            let version = self.new.version;
            for f in is.iter().map(|f| f.def) {
                let uses = version.source.restore_all(&f.uses).into_iter();
                let brand_new: BTreeSet<String> =
                    uses.filter(|u| !old.capabilities.contains(u)).collect();
                if !brand_new.is_empty() {
                    let detail = format!(
                        "new function `{name}` introduces module-level capabilities: {}",
                        brand_new.into_iter().collect::<Vec<_>>().join(", ")
                    );
                    self.report(&label(name), "NEW_MODULE_CAPABILITY", detail);
                }
                let nothing = BodyFacts::default();
                self.body(&label(name), &nothing, &BodyFacts::new(version, &f.body));
            }
        }
    }

    fn function(&mut self, symbol: &str, was: &Function<'v>, is: &Function<'v>) {
        let (old_version, new_version) = (self.old.version, self.new.version);
        let new = is.def;
        let FnDef {
            tier,
            reactive,
            memo,
            fast_math,
            is_drop_glue: _,
            is_priv: _,       // `File::private`
            origin_module: _, // the file
            name: _,
            type_params,
            type_bounds,
            effect_params: _,
            params,
            ret_ty,
            uses,
            fails,
            requires: _, // `conditions`
            ensures_bind,
            ensures,
            decreases: _, // `conditions`
            body,
            span: _,
        } = was.def;

        if *tier != new.tier {
            let (old, new) = (tier.as_str(), new.tier.as_str());
            let detail = format!("execution tier changed from `{old}` to `{new}`");
            self.report(symbol, "TIER_CHANGED", detail);
        }
        for (attribute, old, new) in [
            ("reactive", *reactive, new.reactive),
            ("@memo", *memo, new.memo),
            ("@fast_math", *fast_math, new.fast_math),
        ] {
            if old != new {
                let change = if new { "added" } else { "removed" };
                let detail = format!("`{attribute}` was {change}");
                self.report(symbol, "FN_ATTRIBUTE_CHANGED", detail);
            }
        }
        let new_types = (&new.type_params, &new.params, &new.ret_ty);
        if !self.same(&(type_params, params, ret_ty), &new_types) {
            let print = |version: &Version, f| version.source.restore(&canonical_sig(f));
            let (old, new) = (print(old_version, was.def), print(new_version, new));
            let detail = format!("signature changed: `{old}` -> `{new}`");
            self.report(symbol, "SIGNATURE_CHANGED", detail);
        }
        let bounds = |version: &Version, bounds: &[(String, String)]| -> BTreeSet<String> {
            let bounds = bounds.iter().map(|(p, t)| format!("{p}: {t}"));
            bounds.map(|b| version.source.restore(&b)).collect()
        };
        let old_bounds = bounds(old_version, type_bounds);
        let new_bounds = bounds(new_version, &new.type_bounds);
        if old_bounds != new_bounds {
            let detail = format!("generic trait bounds changed: {old_bounds:?} -> {new_bounds:?}");
            self.report(symbol, "TYPE_BOUNDS_CHANGED", detail);
        }

        let names = |version: &Version, names: &[String]| version.source.restore_all(names);
        let (old_uses, new_uses) = (names(old_version, uses), names(new_version, &new.uses));
        let new_uses = added(&old_uses, &new_uses);
        if !new_uses.is_empty() {
            let detail = format!("added undeclared capabilities: {}", new_uses.join(", "));
            self.report(symbol, "CAPABILITY_ESCALATED", detail);
        }
        let (old_fails, new_fails) = (names(old_version, fails), names(new_version, &new.fails));
        let new_fails = added(&old_fails, &new_fails);
        if !new_fails.is_empty() {
            let detail = format!("added new error modes: {}", new_fails.join(", "));
            self.report(symbol, "FAILURE_SURFACE_EXPANDED", detail);
        }

        type Conditions = for<'f> fn(&'f FnDef) -> &'f [Expr];
        let conditions = |of: Conditions| -> (Exprs, Exprs) {
            let old = of(was.def).iter().map(|e| old_version.in_source(e));
            let new = of(is.def).iter().map(|e| new_version.in_source(e));
            (old.collect(), new.collect())
        };
        let (old_requires, new_requires) = conditions(|f| &f.requires);
        let stricter = without_equal(&new_requires, &old_requires);
        if !stricter.is_empty() {
            let detail = format!(
                "added stricter precondition(s) that may break callers: {}",
                print_all(&stricter)
            );
            self.report(symbol, "REQUIRES_STRENGTHENED", detail);
        }
        let (old_ensures, new_ensures) = conditions(|f| &f.ensures);
        let dropped = without_equal(&old_ensures, &new_ensures);
        if !dropped.is_empty() {
            let detail = format!(
                "dropped or altered postcondition(s): {}",
                print_all(&dropped)
            );
            self.report(symbol, "ENSURES_WEAKENED", detail);
        } else if !ensures.is_empty() && *ensures_bind != new.ensures_bind {
            let detail = "changed `ensures` result binding".into();
            self.report(symbol, "ENSURES_WEAKENED", detail);
        }
        let (old_decreases, new_decreases) = conditions(|f| f.decreases.as_slice());
        if !without_equal(&old_decreases, &new_decreases).is_empty() {
            let detail = format!(
                "termination measure changed (`{}` -> `{}`)",
                print_all(&old_decreases),
                print_all(&new_decreases)
            );
            self.report(symbol, "DECREASES_CHANGED", detail);
        }

        self.meaning(symbol, "`requires` clause", &old_requires, &new_requires);
        self.meaning(symbol, "`ensures` clause", &old_ensures, &new_ensures);
        self.meaning(symbol, "`decreases` clause", &old_decreases, &new_decreases);
        let old_facts = BodyFacts::new(old_version, body);
        let new_facts = BodyFacts::new(new_version, &new.body);
        let of_loops = |facts: &BodyFacts<'v>| [&*facts.invariants, &facts.decreases].concat();
        let (old_loops, new_loops) = (of_loops(&old_facts), of_loops(&new_facts));
        self.meaning(symbol, "specification of a loop", &old_loops, &new_loops);

        self.body(symbol, &old_facts, &new_facts);
        if !self.same(body, &new.body) {
            self.bodies_changed.push(symbol.into());
        }
    }

    fn body(&mut self, symbol: &str, old: &BodyFacts, new: &BodyFacts) {
        let mut compare = |kind, what, these: &Exprs, others: &Exprs| {
            let alone = without_equal(these, others);
            if !alone.is_empty() {
                self.report(symbol, kind, format!("{what}: {}", print_all(&alone)));
            }
        };
        let what = "added `declassify`";
        compare(
            "DECLASSIFY_ADDED",
            what,
            &new.declassified,
            &old.declassified,
        );
        let what = "added `sanitize`";
        compare("SANITIZE_ADDED", what, &new.sanitized, &old.sanitized);
        let what = "removed or altered assertion(s)";
        compare("ASSERT_REMOVED", what, &old.asserts, &new.asserts);
        let what = "removed or altered loop invariant(s)";
        let kind = "LOOP_INVARIANT_REMOVED";
        compare(kind, what, &old.invariants, &new.invariants);
        let what = "removed or altered termination measure(s) of a loop";
        let kind = "LOOP_DECREASES_REMOVED";
        compare(kind, what, &old.decreases, &new.decreases);
        for (tier, count) in &new.remote_calls {
            let before = old.remote_calls.get(tier).copied().unwrap_or(0);
            if *count > before {
                let detail = format!("added calls to tier `{tier}` ({before} -> {count})");
                self.report(symbol, "TIER_RPC_ADDED", detail);
            }
        }
    }
}

fn canonical_sig(f: &FnDef) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}{}: {}", p.mode.prefix(), p.name, fmt::type_source(&p.ty)))
        .collect();
    let tps = if f.type_params.is_empty() {
        String::new()
    } else {
        format!("<{}>", f.type_params.join(", "))
    };
    format!(
        "fn {}{}({}) -> {}",
        f.name,
        tps,
        params.join(", "),
        fmt::type_source(&f.ret_ty)
    )
}

/// Runs `f` while what a program prints goes nowhere, because the output of the tool is data.
fn without_output<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    unsafe extern "C" {
        fn dup(fd: i32) -> i32;
        fn dup2(from: i32, to: i32) -> i32;
        fn fflush(stream: *mut std::ffi::c_void) -> i32;
    }
    fn flush() {
        let _ = io::stdout().flush();
        // SAFETY: a null stream means all streams of C.
        unsafe { fflush(std::ptr::null_mut()) };
    }
    struct Restore(OwnedFd);
    impl Drop for Restore {
        fn drop(&mut self) {
            flush();
            // SAFETY: `self.0` is open until after this call.
            unsafe { dup2(self.0.as_raw_fd(), 1) };
        }
    }
    // Two threads that save and restore in turns would leave the output closed.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let nowhere = std::fs::File::create("/dev/null")?;
    flush();
    // SAFETY: descriptor 1 is the standard output.
    let saved = unsafe { dup(1) };
    if saved < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `dup` has made `saved` for this owner alone.
    let _restore = Restore(unsafe { OwnedFd::from_raw_fd(saved) });
    // SAFETY: both descriptors are open.
    if unsafe { dup2(nowhere.as_raw_fd(), 1) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(f())
}

struct Run {
    leaked_allocs: i64,
    median_us: u64,
}

fn run_main(m: &Module, times: usize) -> Result<Run, String> {
    let mut concrete = m.clone();
    crate::mono::specialize_module(&mut concrete);
    // SAFETY: reads a counter.
    let live = || unsafe { crate::backend::jit_rt::axiom_mem_live_allocs() } as i64;
    let run = || -> Result<Run, String> {
        let before = live();
        let mut all_us = Vec::with_capacity(times);
        for _ in 0..times {
            let running = Running::start();
            let result = crate::backend::codegen_x86_64::jit_run_native(&concrete);
            drop(running);
            all_us.push((result.map_err(|e| e.to_string())?.exec_ns / 1000) as u64);
        }
        all_us.sort_unstable();
        Ok(Run {
            leaked_allocs: live() - before,
            median_us: all_us[times / 2],
        })
    };
    without_output(run).map_err(|e| format!("cannot redirect the output: {e}"))?
}

/// Runs both versions of `main()`. `Ok(None)` when neither has one that can run alone.
fn run_both(old: &Module, new: &Module, times: usize) -> Result<Option<(Run, Run)>, String> {
    let is_main = |it: &Item| matches!(it, Item::Fn(f) if f.name == "main" && f.params.is_empty());
    let run = |side: &str, m| run_main(m, times).map_err(|e| format!("{side} main(): {e}"));
    match (old.items.iter().any(is_main), new.items.iter().any(is_main)) {
        (false, false) => Ok(None),
        (true, true) => Ok(Some((run("old", old)?, run("new", new)?))),
        (true, false) => Err("the new version has no main() without parameters".into()),
        (false, true) => Err("the old version has no main() without parameters".into()),
    }
}

/// Each report comes with the source names of its program.
fn static_memory_regressions(
    (old, old_names): (&MemProfileReport, &SourceNames),
    (new, new_names): (&MemProfileReport, &SourceNames),
) -> Vec<String> {
    let mut found = Vec::new();
    if !old.metal_linked && new.metal_linked {
        found.push("unexpected Metal/Foundation linking introduced (+~12 MB baseline RSS)".into());
    }
    if new.soa_vecs_lowered < old.soa_vecs_lowered {
        found.push(format!(
            "Auto-SoA Vec<Struct> lowering regressed: {} -> {}",
            old.soa_vecs_lowered, new.soa_vecs_lowered
        ));
    }
    if new.soa_dead_cols_eliminated < old.soa_dead_cols_eliminated {
        found.push(format!(
            "Auto-SoA dead-column DCE regressed: {} -> {} eliminated columns",
            old.soa_dead_cols_eliminated, new.soa_dead_cols_eliminated
        ));
    }
    if new.auto_arenas_promoted < old.auto_arenas_promoted {
        found.push(format!(
            "Auto-Arena escape promotion regressed: {} -> {} arenas",
            old.auto_arenas_promoted, new.auto_arenas_promoted
        ));
    }
    let hints = |report: &MemProfileReport, names: &SourceNames| -> Vec<(String, String)> {
        let functions = report.functions.iter();
        let hints = functions.flat_map(|f| {
            let name = names.restore(&f.fn_name);
            f.hints
                .iter()
                .map(move |h| (name.clone(), names.restore(h)))
        });
        hints.collect()
    };
    let old_hints = hints(old, old_names);
    for (name, hint) in hints(new, new_names) {
        if !old_hints.contains(&(name.clone(), hint.clone())) {
            found.push(format!("new allocation hotspot in fn `{name}`: {hint}"));
        }
    }
    found
}

fn measure_memory(
    old: &Module,
    new: &Module,
    comparison: &Comparison,
) -> Result<Vec<String>, String> {
    let profile = |side: &str, m| {
        profile_memory_module(m, false).map_err(|e| format!("{side} memory profile: {e}"))
    };
    let (old_report, new_report) = (profile("old", old)?, profile("new", new)?);
    let mut found = static_memory_regressions(
        (&old_report, &comparison.old.version.source),
        (&new_report, &comparison.new.version.source),
    );
    if let Some((old, new)) = run_both(old, new, 1)?
        && new.leaked_allocs > old.leaked_allocs.max(0)
    {
        found.push(format!(
            "heap allocation leak detected in main(): live_allocs delta {} -> +{}",
            old.leaked_allocs, new.leaked_allocs
        ));
    }
    Ok(found)
}

fn measure_speed(old: &Module, new: &Module) -> Result<Vec<String>, String> {
    let Some((old, new)) = run_both(old, new, 5)? else {
        return Err("there is no main() without parameters to run".into());
    };
    let (old_us, new_us) = (old.median_us, new.median_us);
    if new_us <= old_us.saturating_mul(3) / 2 || new_us.saturating_sub(old_us) <= 100 {
        return Ok(Vec::new());
    }
    Ok(vec![format!(
        "JIT execution regressed {:.2}x: {} us -> {} us",
        new_us as f64 / old_us.max(1) as f64,
        old_us,
        new_us
    )])
}

pub fn audit_diff_modules(old_src: &str, new_src: &str) -> Result<AuditDiffReport, String> {
    audit_diff_modules_with_opts(old_src, new_src, false, false)
}

/// Machine-auditable Axiom Lock diff gate with optional static/live memory regression checking
/// (`check_mem`) and JIT performance regression checking (`check_perf`).
pub fn audit_diff_modules_with_opts(
    old_src: &str,
    new_src: &str,
    check_mem: bool,
    check_perf: bool,
) -> Result<AuditDiffReport, String> {
    audit_diff_with_strength(old_src, new_src, check_mem, check_perf, false)
}

pub fn audit_diff_with_strength(
    old_src: &str,
    new_src: &str,
    check_mem: bool,
    check_perf: bool,
    check_strength: bool,
) -> Result<AuditDiffReport, String> {
    let link = |side: &str, src: &str| {
        Sources::link_text(src).map_err(|e| format!("{side} module: {}", e.message))
    };
    let (old, new) = (link("old", old_src)?, link("new", new_src)?);
    let checks = (check_mem, check_perf, check_strength);
    Ok(audit_diff_workspaces(&old, &new, Vec::new(), checks))
}

/// Compares two programs with everything that they import. Each path is a file or a directory.
pub fn audit_diff_paths(
    old: &Path,
    new: &Path,
    check_mem: bool,
    check_perf: bool,
    check_strength: bool,
) -> Result<AuditDiffReport, String> {
    let (old_ws, new_ws) = (load_workspace(old)?, load_workspace(new)?);
    let skipped = match old.is_dir() && new.is_dir() {
        true => skipped_files(old, new, &old_ws)?,
        false => Vec::new(),
    };
    let checks = (check_mem, check_perf, check_strength);
    Ok(audit_diff_workspaces(&old_ws, &new_ws, skipped, checks))
}

/// Whether the new version passes and what `axiom audit-diff` prints, for the arguments after the
/// name of the command. A measurement runs both programs, so a worker does it: there a program has
/// limits.
pub fn audit_diff_command(args: &[String]) -> Result<(bool, String), String> {
    if !args.iter().any(|a| a == "--mem" || a == "--perf") {
        return audit_diff_text(args);
    }
    let mut worker = Worker::new(vec!["audit-diff".into()]);
    let outcome = worker.ask(&json::str_array(args), None);
    eprint!("{}", outcome.output);
    let reply = json::parse(&outcome.result?).ok_or("the worker gave no answer")?;
    let text = |key| reply.get(key).and_then(json::Value::as_str);
    match text("printed") {
        Some(printed) => Ok((
            reply.get("passed") == Some(&json::Value::Bool(true)),
            printed.into(),
        )),
        None => Err(text("error").unwrap_or("the worker gave no answer").into()),
    }
}

fn audit_diff_text(args: &[String]) -> Result<(bool, String), String> {
    let has = |flag| args.iter().any(|a| a == flag);
    let [old, new, ..] = args else {
        return Err("two versions are needed".into());
    };
    let (mem, perf, strength) = (has("--mem"), has("--perf"), has("--strength"));
    let report = audit_diff_paths(Path::new(old), Path::new(new), mem, perf, strength)?;
    let printed = match has("--json") {
        true => render_audit_diff_json(&report) + "\n",
        false => render_audit_diff_human(&report),
    };
    Ok((report.passed, printed))
}

/// The process that `audit_diff_command` starts.
pub fn run_audit_diff_worker() -> io::Result<()> {
    worker::serve(|args| {
        let args = json::parse(args).unwrap_or(json::Value::Null);
        let args = args.as_array().unwrap_or_default().iter();
        let args: Vec<String> = args.filter_map(|a| Some(a.as_str()?.into())).collect();
        match audit_diff_text(&args) {
            Ok((passed, printed)) => {
                format!(
                    "{{\"passed\":{passed},\"printed\":{}}}",
                    json::esc(&printed)
                )
            }
            Err(e) => format!("{{\"error\":{}}}", json::esc(&e)),
        }
    })
}

/// The files in the folder `old` that no import of the entry reaches, and that are not the same in
/// `new`. Nothing else looks at what they promise.
fn skipped_files(
    old: &Path,
    new: &Path,
    old_ws: &LoadedWorkspace,
) -> Result<Vec<AxiomViolation>, String> {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let reached: BTreeSet<_> = old_ws.files.values().map(|f| canonical(&f.0)).collect();
    let paths = walk_ax_files(old)?;
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .map_err(|e| format!("error reading '{}': {e}", path.display()))
    };
    let mut skipped = Vec::new();
    for path in paths.iter().filter(|p| !reached.contains(&canonical(p))) {
        let name = path.strip_prefix(old).unwrap_or(path);
        let is_now = new.join(name);
        let change = if !is_now.is_file() {
            "was removed"
        } else {
            let (was, is) = (read(path)?, read(&is_now)?);
            let same = match (parse_module(&was), parse_module(&is)) {
                (Ok(mut left), Ok(mut right)) => {
                    align_temporaries(&was, &is, &mut left, &mut right);
                    same_meaning(&left, &right)
                }
                _ => was == is,
            };
            if same {
                continue;
            }
            "changed"
        };
        skipped.push(AxiomViolation {
            symbol: name.display().to_string(),
            kind: "FILE_NOT_COMPARED".into(),
            detail: format!(
                "the file {change}, but the entry of the old version does not import it. Compare it on its own."
            ),
        });
    }
    Ok(skipped)
}

fn audit_diff_workspaces(
    old_ws: &LoadedWorkspace,
    new_ws: &LoadedWorkspace,
    mut violations: Vec<AxiomViolation>,
    (check_mem, check_perf, check_strength): (bool, bool, bool),
) -> AuditDiffReport {
    let (old_mod, new_mod) = (&old_ws.merged, &new_ws.merged);
    let (mut before, mut after) = (old_ws.files.clone(), new_ws.files.clone());
    for (name, (path, src, module)) in &mut before {
        if path.starts_with("<stdlib>") {
            continue;
        }
        let peer = if name == &old_ws.entry_module {
            &new_ws.entry_module
        } else if name == &new_ws.entry_module {
            continue;
        } else {
            name
        };
        if let Some((_, other, next)) = after.get_mut(peer) {
            align_temporaries(src, other, module, next);
        }
    }
    let (old_version, new_version) = (Version::new(old_ws, before), Version::new(new_ws, after));
    let mut comparison = Comparison::new(&old_version, &new_version);
    let (old_files, new_files) = (old_version.files(), new_version.files());
    let names: BTreeSet<&str> = old_files.keys().chain(new_files.keys()).copied().collect();
    let nothing = File::default();
    for name in names {
        let (old, new) = (old_files.get(name), new_files.get(name));
        if let (Some(old), Some(new)) = (old, new) {
            let shown = if name.is_empty() { &new_mod.name } else { name };
            comparison.module(shown, old, new);
        }
        comparison.file(name, old.unwrap_or(&nothing), new.unwrap_or(&nothing));
    }
    violations.append(&mut comparison.violations);

    let old_rep = analyze_module(old_mod);
    let new_rep = analyze_module(new_mod);
    let new_statuses: BTreeMap<&str, &VerifyStatus> = new_rep
        .tier1
        .iter()
        .map(|v| (v.fn_name.as_str(), &v.status))
        .collect();
    let old_proven: BTreeSet<&str> = old_rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.as_str())
        .collect();
    let mut proof_regressions = Vec::new();
    for name in old_proven {
        let shown = comparison.old.version.source.restore(name);
        let status = match comparison.proofs.get(name) {
            Some(now) => new_statuses.get(now.as_str()),
            // Its removal is a change of the program, which is reported or allowed as one.
            None if comparison.is_gone(name) => continue,
            None => new_statuses.get(name),
        };
        match status {
            Some(VerifyStatus::Proven) => {}
            Some(st) => proof_regressions.push(format!("{shown}: PROVEN -> {}", st.as_str())),
            None => proof_regressions.push(format!("{shown}: PROVEN -> UNVERIFIED")),
        }
    }

    let origins = new_ws.origins();
    let diagnostics = new_rep.tier0.diagnostics.iter();
    let tier0_diagnostics: Vec<String> = diagnostics
        .filter(|d| d.severity == "ERROR")
        .map(|d| {
            let place = origins.at(&d.symbol, d.line, d.col);
            format!("[{}] {place}: {} — {}", d.code, d.symbol, d.message)
        })
        .collect();
    let tier0_errors = tier0_diagnostics.len();
    let count = |status: VerifyStatus| new_rep.tier1.iter().filter(|v| v.status == status).count();

    let contract_strength = check_strength.then(|| {
        let mut rows = strength::assess(new_mod, &new_rep.tier1);
        for row in &mut rows {
            row.function = comparison.new.version.source.restore(&row.function);
        }
        rows
    });
    for row in contract_strength.iter().flatten() {
        if let Some(code) = row.warning {
            violations.push(AxiomViolation {
                symbol: row.function.clone(),
                kind: code.into(),
                detail: row.reason().into(),
            });
        }
    }

    let tier1_failed = count(VerifyStatus::ProofFailed);
    // A program does what it says when it runs, so a version that is refused must not run.
    let is_refused = !violations.is_empty() || !proof_regressions.is_empty() || tier1_failed > 0;
    let runnable = if old_rep.tier0.has_errors() {
        Err("the old version has Tier 0 errors".to_string())
    } else if new_rep.tier0.has_errors() {
        Err("the new version has Tier 0 errors".to_string())
    } else if is_refused {
        Err("the new version is refused without a measurement".to_string())
    } else {
        Ok(())
    };
    type Measure<'a> = &'a dyn Fn() -> Result<Vec<String>, String>;
    let gate = |requested: bool, measure: Measure| {
        if !requested {
            return (Gate::NotRequested, Vec::new());
        }
        match runnable.clone().and_then(|()| measure()) {
            Ok(regressions) => (Gate::Measured, regressions),
            Err(reason) => (Gate::NotMeasured(reason), Vec::new()),
        }
    };
    let (mem_status, mem_regressions) =
        gate(check_mem, &|| measure_memory(old_mod, new_mod, &comparison));
    let (perf_status, perf_regressions) = gate(check_perf, &|| measure_speed(old_mod, new_mod));

    let passed = violations.is_empty()
        && proof_regressions.is_empty()
        && mem_status.is_open()
        && perf_status.is_open()
        && mem_regressions.is_empty()
        && perf_regressions.is_empty()
        && tier0_errors == 0
        && tier1_failed == 0;
    let verdict = if passed {
        "AXIOM_LOCK_PASS"
    } else {
        "AXIOM_LOCK_VIOLATED"
    };

    AuditDiffReport {
        contract_strength,
        old_module: old_mod.name.clone(),
        new_module: new_mod.name.clone(),
        passed,
        verdict: verdict.into(),
        axiom_violations: violations,
        proof_regressions,
        mem_status,
        perf_status,
        mem_regressions,
        perf_regressions,
        fns_body_changed: comparison.bodies_changed,
        tier0_errors,
        tier0_diagnostics,
        tier1_proven: count(VerifyStatus::Proven),
        tier1_failed,
        tier1_fallback: count(VerifyStatus::FallbackSim),
        tier1_unchecked: count(VerifyStatus::Unchecked),
    }
}

pub fn render_audit_diff_json(rep: &AuditDiffReport) -> String {
    let viols: Vec<String> = rep
        .axiom_violations
        .iter()
        .map(|v| {
            format!(
                "{{\"symbol\": {}, \"kind\": {}, \"detail\": {}}}",
                json::esc(&v.symbol),
                json::esc(&v.kind),
                json::esc(&v.detail)
            )
        })
        .collect();
    let json = format!(
        "{{\n  \"old_module\": {},\n  \"new_module\": {},\n  \"verdict\": {},\n  \"passed\": {},\n  \"axiom_violations\": {},\n  \"proof_regressions\": {},\n  \"mem_status\": {},\n  \"perf_status\": {},\n  \"mem_regressions\": {},\n  \"perf_regressions\": {},\n  \"fns_body_changed\": {},\n  \"tier0_errors\": {},\n  \"tier0_diagnostics\": {},\n  \"tier1_proven\": {},\n  \"tier1_failed\": {},\n  \"tier1_fallback\": {},\n  \"tier1_unchecked\": {}\n}}",
        json::esc(&rep.old_module),
        json::esc(&rep.new_module),
        json::esc(&rep.verdict),
        rep.passed,
        json::raw_array(&viols),
        json::str_array(&rep.proof_regressions),
        json::esc(&rep.mem_status.to_text()),
        json::esc(&rep.perf_status.to_text()),
        json::str_array(&rep.mem_regressions),
        json::str_array(&rep.perf_regressions),
        json::str_array(&rep.fns_body_changed),
        rep.tier0_errors,
        json::str_array(&rep.tier0_diagnostics),
        rep.tier1_proven,
        rep.tier1_failed,
        rep.tier1_fallback,
        rep.tier1_unchecked
    );
    strength::append_json(json, rep.contract_strength.as_deref())
}

pub fn render_audit_diff_human(rep: &AuditDiffReport) -> String {
    let mut out = format!(
        "=== Axiom Lock Audit Diff: `{}` -> `{}` ===\n",
        rep.old_module, rep.new_module
    );
    out.push_str(&format!(
        "  Verdict:           {} (tier0_errors={}, proven={}, failed={}, fallback={}, unchecked={})\n",
        rep.verdict,
        rep.tier0_errors,
        rep.tier1_proven,
        rep.tier1_failed,
        rep.tier1_fallback,
        rep.tier1_unchecked
    ));
    if !rep.fns_body_changed.is_empty() {
        out.push_str(&format!(
            "  Bodies Refactored: {}\n",
            rep.fns_body_changed.join(", ")
        ));
    }
    for d in &rep.tier0_diagnostics {
        out.push_str(&format!("  ✗ TIER 0 ERROR: {}\n", d));
    }
    for v in &rep.axiom_violations {
        out.push_str(&format!(
            "  ✗ AXIOM VIOLATION [{} @ {}]: {}\n",
            v.kind, v.symbol, v.detail
        ));
    }
    for r in &rep.proof_regressions {
        out.push_str(&format!("  ✗ PROOF REGRESSION: {}\n", r));
    }
    for (name, gate) in [("MEMORY", &rep.mem_status), ("PERF", &rep.perf_status)] {
        if let Gate::NotMeasured(reason) = gate {
            out.push_str(&format!("  ✗ {name} NOT MEASURED: {reason}\n"));
        }
    }
    for m in &rep.mem_regressions {
        out.push_str(&format!("  ✗ MEMORY REGRESSION: {}\n", m));
    }
    for p in &rep.perf_regressions {
        out.push_str(&format!("  ✗ PERF REGRESSION: {}\n", p));
    }
    if let Some(rows) = &rep.contract_strength {
        out.push_str(&strength::human(rows));
    }
    out
}
