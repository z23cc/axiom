//! Generate the checked-in card from the reference example and embedded stdlib.
use crate::{ast::Item, fmt, parser::parse_module, stdlib::MODULES};

const PICKS: &[(&str, &str, &[&str])] = &[
    (
        "std_math",
        "",
        &["min", "max", "clamp", "abs", "gcd", "isqrt"],
    ),
    (
        "std_bytes",
        "Bytes",
        &[
            "new",
            "from_str",
            "len",
            "get",
            "set",
            "push",
            "slice",
            "find_byte",
            "to_hex",
        ],
    ),
    (
        "std_collections",
        "StrSet",
        &["new", "contains", "insert", "remove", "len"],
    ),
    (
        "std_collections",
        "Deque",
        &["new", "push_back", "pop_front"],
    ),
    (
        "std_json_value",
        "",
        &[
            "json_parse_value",
            "json_field",
            "json_at",
            "json_as_str",
            "json_as_u64",
            "json_builder",
            "json_add_str",
            "json_finish",
        ],
    ),
];

pub(super) fn generate() -> Result<String, String> {
    let example = include_str!("../../docs/reference/contracts.md")
        .split_once("```axiom\n")
        .and_then(|(_, s)| s.split_once("```"))
        .ok_or("missing reference example")?
        .0;
    let m = parse_module(example).map_err(|e| format!("{e:?}"))?;
    let mut card =
        include_str!("primer.in.md").replace("{{example}}", fmt::format_module(&m).trim());
    for &(module, ty, names) in PICKS {
        let (_, src) = MODULES.iter().find(|(id, _)| *id == module).ok_or(module)?;
        let m = parse_module(src).map_err(|e| format!("{module}: {e:?}"))?;
        card.push_str(format!("\n### {module} {ty}").trim_end());
        card.push_str("\n\n```axiom\n");
        for &name in names {
            let sig = m
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Fn(f)
                        if ty.is_empty() && f.name == name && m.public_symbols.contains(name) =>
                    {
                        Some(fmt::format_fn_signature(f))
                    }
                    Item::Impl(im) if im.target_ty == ty => im
                        .methods
                        .iter()
                        .find(|f| f.name == name && !f.is_priv)
                        .map(|f| fmt::format_fn(f, Some(ty), 0, false)),
                    _ => None,
                })
                .ok_or_else(|| format!("missing public signature {module} {ty}.{name}"))?;
            card.push_str(sig.lines().next().unwrap());
            card.push('\n');
        }
        card.push_str("```\n");
    }
    Ok(card)
}
