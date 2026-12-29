use super::*;
use std::collections::btree_map::Entry;

/// A call of one of these never reaches a function of the program. The other built-in functions
/// are keywords, which cannot be the name of a function.
const BUILT_IN: [&str; 5] = ["assert", "assert_eq", "comptime", "secret", "taint"];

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
    let mut found = Vec::new();
    for (kind, name, span) in m.items.iter().filter_map(definition) {
        let is_fn = matches!(kind, "function" | "extern function");
        let (owner, suggestion) = if is_fn && BUILT_IN.contains(&name) {
            ("a built-in function".to_string(), "rename it")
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
    found
}
