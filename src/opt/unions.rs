//! A value of an enum says itself which variant it has, so a union of states of one enum is that
//! enum. Other unions need a separate tag for native pattern matching.

use crate::ast::*;
use crate::opt::generic_types::{generic_instance, map_module_types, parse_generic_inst_str};
use std::collections::BTreeSet;

pub(crate) fn join_states(m: &mut Module) {
    let enums: BTreeSet<String> = (m.items.iter())
        .filter_map(|item| match item {
            Item::Typestate(def) if def.type_params.is_empty() => Some(def.name.clone()),
            _ => None,
        })
        .collect();
    map_module_types(m, &|ty: &TypeExpr| joined(ty, &enums));
}

fn joined(ty: &TypeExpr, enums: &BTreeSet<String>) -> TypeExpr {
    match ty {
        TypeExpr::Union(_) => {
            let mut parts = Vec::new();
            add_parts(ty, enums, &mut parts);
            if parts.iter().any(|part| *part != parts[0]) {
                for part in &mut parts {
                    let name = match part {
                        TypeExpr::Typestate(name, _) => name.as_str(),
                        // A type in brackets is kept as its text.
                        TypeExpr::Named(text) => text.split_once('<').map_or("", |(name, _)| name),
                        _ => continue,
                    };
                    if let Some(name) = enums.get(name) {
                        *part = TypeExpr::Named(name.clone());
                    }
                }
            }
            let mut different: Vec<TypeExpr> = Vec::new();
            for part in parts {
                if !different.contains(&part) {
                    different.push(part);
                }
            }
            match different.as_slice() {
                [one] => one.clone(),
                _ => TypeExpr::Union(different),
            }
        }
        TypeExpr::Fn { params, ret, uses } => TypeExpr::Fn {
            params: params.iter().map(|ty| joined(ty, enums)).collect(),
            ret: Box::new(joined(ret, enums)),
            uses: uses.clone(),
        },
        TypeExpr::Named(text) if text.contains('|') => {
            let Some((base, args)) = parse_generic_inst_str(text) else {
                return ty.clone();
            };
            let args: Vec<_> = (args.iter())
                .map(|ty| joined(ty, enums).display())
                .collect();
            generic_instance(&base, &args.join(","))
        }
        _ => ty.clone(),
    }
}

fn add_parts(ty: &TypeExpr, enums: &BTreeSet<String>, parts: &mut Vec<TypeExpr>) {
    match ty {
        TypeExpr::Union(inner) => inner.iter().for_each(|ty| add_parts(ty, enums, parts)),
        _ => parts.push(joined(ty, enums)),
    }
}

const UNION_PREFIX: &str = "$union$";

pub(super) fn is_tagged(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if is_union_name(name))
}

pub(crate) fn is_union_name(name: &str) -> bool {
    name.starts_with(UNION_PREFIX)
}

/// The single-word representation shared by scalar table columns and map values.
pub(crate) fn is_word(ty: &TypeExpr) -> bool {
    use TypeExpr::*;
    let is_word = |ty: &TypeExpr| matches!(ty, U64 | I64 | Key(_) | F64 | Bool | Str);
    is_word(ty) || matches!(ty, Union(types) if types.iter().all(is_word))
}

/// Use an ordinary enum for unions that need a tag so calls, returns, drop glue and field
/// layout all use the same representation. The member order is independent of spelling.
pub(crate) fn tag_unions(m: &mut Module) {
    let defs = std::cell::RefCell::new(std::collections::BTreeMap::new());
    map_module_types(m, &|ty: &TypeExpr| {
        let TypeExpr::Union(parts) = ty else {
            return ty.clone();
        };
        // Mixed scalar unions only admit wildcard and binding patterns. Preserve their
        // one-word storage ABI. Integer-only unions need signedness for range patterns.
        if is_word(ty)
            && !parts
                .iter()
                .all(|t| matches!(t, TypeExpr::U64 | TypeExpr::I64))
        {
            return ty.clone();
        }
        let mut parts = parts.clone();
        parts.sort_by_cached_key(TypeExpr::display);
        let key: Vec<_> = parts.iter().map(TypeExpr::display).collect();
        let mut defs = defs.borrow_mut();
        let index = defs.len();
        let def = defs.entry(key).or_insert_with(|| {
            let span = Span::default();
            let variants = parts
                .into_iter()
                .enumerate()
                .map(|(i, ty)| StateVariant {
                    name: format!("Member{i}"),
                    fields: vec![FieldDef {
                        name: "value".into(),
                        ty,
                        is_priv: false,
                        span,
                    }],
                    span,
                })
                .collect();
            TypestateDef {
                name: format!("{UNION_PREFIX}{index}"),
                type_params: vec![],
                is_linear: false,
                variants,
                span,
            }
        });
        TypeExpr::Named(def.name.clone())
    });
    m.items
        .extend(defs.into_inner().into_values().map(Item::Typestate));
}
