//! A value of an enum says itself which variant it has, so a union of states of one enum is that
//! enum. A value of any other union does not say which of the types it has.

use crate::ast::*;
use crate::opt::generic_types::{generic_instance, map_module_types, parse_generic_inst_str};
use std::collections::BTreeSet;

pub(super) fn join_states(m: &mut Module) {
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
        TypeExpr::Named(text) if text.contains('|') => {
            if let Some((params, ret)) = ty.parse_fn_type() {
                let params: Vec<_> = params.iter().map(|ty| joined(ty, enums)).collect();
                return TypeExpr::fn_type(&params, &joined(&ret, enums));
            }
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
