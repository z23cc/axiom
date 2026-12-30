use super::*;
use crate::frontend::namespaces::method_symbol;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::btree_map::Entry;

/// A call of one of these never reaches a function of the program. The other built-in functions
/// are keywords, which cannot be the name of a function.
pub(crate) const BUILT_IN: [&str; 5] = ["assert", "assert_eq", "comptime", "secret", "taint"];

pub(crate) const BUILT_IN_EFFECTS: [&str; 13] = [
    "AuditLog", "Clock", "Console", "Ffi", "Fs", "Gpu", "Io", "Mem", "Net", "Out", "Rand", "Task",
    "Time",
];

/// These have a method `len`, and so has every table.
const LIKE_TABLES: [&str; 2] = ["Out", "Str"];

/// What an item defines. An impl adds to a type and has no name of its own.
fn definition(item: &Item) -> Option<(&'static str, &str, Span)> {
    Some(match item {
        Item::Struct(s) => ("struct", &s.name, s.span),
        Item::Table(t) => ("table", &t.name, t.span),
        Item::Typestate(ts) => ("enum", &ts.name, ts.span),
        Item::Effect(ef) => ("effect", &ef.name, ef.span),
        Item::Fn(f) => ("function", &f.name, f.span),
        Item::ExternFn(ef) => ("extern function", &ef.name, ef.span),
        Item::TypeAlias(td) => ("type", &td.name, td.span),
        Item::Trait(tr) => ("trait", &tr.name, tr.span),
        Item::Test(t) => ("test", &t.name, t.span),
        Item::Impl(_) => return None,
    })
}

/// The items with a name that is already taken, by another item or by the language. Every engine
/// would run only one of the two, whatever the other one says.
pub(super) fn duplicate_names(m: &Module) -> Vec<Diagnostic> {
    let mut first: BTreeMap<(bool, &str), (&str, Span)> = BTreeMap::new();
    let mut methods: BTreeMap<String, (&ImplDef, &FnDef)> = BTreeMap::new();
    for item in &m.items {
        let Item::Impl(im) = item else { continue };
        for method in &im.methods {
            let symbol = method_symbol(&im.target_ty, &method.name);
            methods.entry(symbol).or_insert((im, method));
        }
    }
    let mut found = Vec::new();
    for (kind, name, span) in m.items.iter().filter_map(definition) {
        let is_fn = matches!(kind, "function" | "extern function");
        let (owner, suggestion) = if is_fn && BUILT_IN.contains(&name) {
            ("a built-in function".to_string(), "rename it")
        } else if kind == "table" && LIKE_TABLES.contains(&name) {
            let owner = format!("a built-in type, and `{name}.len` would mean both");
            (owner, "rename it")
        } else if let Some((im, method)) = methods.get(name).filter(|_| is_fn) {
            (
                format!(
                    "the method '{}' of '{}' on line {} in the compiled program",
                    method.name, im.target_ty, method.span.line
                ),
                "rename one of the two",
            )
        } else {
            // The name of a test is a text, which no code can refer to.
            match first.entry((kind == "test", name)) {
                Entry::Occupied(other) => {
                    let (other, other_span) = other.get();
                    (
                        format!("the {other} on line {}", other_span.line),
                        "remove or rename one of the two",
                    )
                }
                Entry::Vacant(place) => {
                    place.insert((kind, span));
                    continue;
                }
            }
        };
        found.push(Diagnostic {
            code: "DUPLICATE_DEFINITION".into(),
            severity: "ERROR".into(),
            symbol: name.into(),
            line: span.line,
            col: span.col,
            message: format!("{kind} '{name}' has the name of {owner}"),
            suggestions: vec![suggestion.into()],
            auto_patches: Vec::new(),
        });
    }
    found.extend(conflicting_symbols(m));
    found
}

/// Two `extern fn` of one C symbol are the same function, so they must have the same types.
fn conflicting_symbols(m: &Module) -> Vec<Diagnostic> {
    let declared = DeclaredTypes::of(m);
    let types = |ef: &ExternFnDef| {
        let params = ef.params.iter().map(|p| &p.ty);
        let types = params.chain([&ef.ret_ty]);
        let types = types.map(|ty| declared.resolve(ty).clone());
        types.collect::<Vec<_>>()
    };
    let mut first: BTreeMap<&str, &ExternFnDef> = BTreeMap::new();
    let mut found = Vec::new();
    for item in &m.items {
        let Item::ExternFn(ef) = item else { continue };
        let other = *first.entry(&ef.link_name).or_insert(ef);
        if types(other) != types(ef) {
            found.push(Diagnostic {
                code: "FFI_ABI_MISMATCH".into(),
                severity: "ERROR".into(),
                symbol: ef.name.clone(),
                line: ef.span.line,
                col: ef.span.col,
                message: format!(
                    "extern function '{}' has other types here than in the declaration on line {}",
                    ef.link_name, other.span.line
                ),
                suggestions: vec!["give both declarations the types of the C function".into()],
                auto_patches: Vec::new(),
            });
        }
    }
    found
}

/// The error for a name that a module cannot use.
pub(super) fn unusable_name(v: &VisibilityViolation) -> Diagnostic {
    let (module, name) = (&v.target_module, &v.symbol);
    let mut auto_patches = Vec::new();
    let (code, message, suggestion) = match &v.problem {
        NameProblem::Private => {
            auto_patches.push(AutoPatch {
                op: "replace_in_fn_sig".into(),
                fn_name: name.clone(),
                line: v.span.line,
                find: format!("fn {name}"),
                replace: format!("pub fn {name}"),
                description: format!(
                    "export `{name}` publicly as `pub fn {name}` in module `{module}`"
                ),
            });
            (
                "PRIVATE_SYMBOL_ACCESS",
                format!(
                    "cannot access private symbol '{module}::{name}' from module '{}'",
                    v.caller_module
                ),
                format!("mark `{name}` as `pub` in module `{module}`"),
            )
        }
        NameProblem::Ambiguous { other } => (
            "AMBIGUOUS_NAME",
            format!("'{name}' can be '{module}::{name}' or '{other}::{name}'"),
            format!("write `{module}::{name}` or `{other}::{name}`"),
        ),
        NameProblem::NotImported => (
            "UNKNOWN_MODULE",
            format!(
                "module '{}' does not import a module '{module}', as '{module}::{name}' needs",
                v.caller_module
            ),
            format!("add `import {module};`"),
        ),
        NameProblem::Missing => (
            "UNKNOWN_SYMBOL",
            format!("module '{module}' has no item '{name}'"),
            format!("define `{name}` in module `{module}`, or correct the name"),
        ),
    };
    Diagnostic {
        code: code.into(),
        severity: "ERROR".into(),
        symbol: name.clone(),
        line: v.span.line,
        col: v.span.col,
        message,
        suggestions: vec![suggestion],
        auto_patches,
    }
}
