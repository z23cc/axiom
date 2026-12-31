//! Resolve references only against declarations in this index.
use super::Symbol;
use crate::ast::{split_top_level, TypeExpr};
use crate::frontend::namespaces::Names;
use std::collections::{BTreeMap, BTreeSet};

fn visit_types(ty: &TypeExpr, state: &impl Fn(&str, &str) -> bool, visit: &mut impl FnMut(&str)) {
    match ty {
        TypeExpr::Named(name) => {
            if let Some((base, args)) = name.strip_suffix('>').and_then(|s| s.split_once('<')) {
                visit(base);
                if state(base, args.trim()) {
                    return;
                }
                for arg in split_top_level(args, ',') {
                    visit_types(&TypeExpr::parse(arg), state, visit);
                }
            } else {
                visit(name);
            }
        }
        TypeExpr::Key(table) | TypeExpr::Typestate(table, _) => visit(table),
        TypeExpr::Tainted(inner) | TypeExpr::Secret(_, inner) => visit_types(inner, state, visit),
        TypeExpr::Union(types) => {
            for ty in types {
                visit_types(ty, state, visit);
            }
        }
        TypeExpr::Fn { params, ret, .. } => {
            for param in params {
                visit_types(param, state, visit);
            }
            visit_types(ret, state, visit);
        }
        _ => {}
    }
}

pub fn link(symbols: &mut [Symbol], names: Option<&Names<'_>>) {
    let mut declarations = BTreeMap::<&str, Vec<usize>>::new();
    for (i, symbol) in symbols.iter().enumerate() {
        if matches!(
            symbol.kind.as_str(),
            "struct" | "enum" | "table" | "type" | "trait"
        ) {
            declarations.entry(&symbol.name).or_default().push(i);
        }
    }

    let mut links = vec![BTreeSet::new(); symbols.len()];
    for (i, source) in symbols.iter().enumerate() {
        let resolve = |text: &str, is_trait: Option<bool>| {
            let (module, name) = text
                .rsplit_once("::")
                .map_or((None, text), |(m, n)| (Some(m), n));
            let candidates = declarations.get(name)?;
            // Project ownership must follow the compiler's imports, including aliases.
            let scope = match names {
                Some(names) => Some(names.owner(&source.module, text)?),
                None => module.or_else(|| {
                    candidates
                        .iter()
                        .any(|&j| symbols[j].module == source.module)
                        .then_some(source.module.as_str())
                }),
            };
            let mut matches = candidates.iter().copied().filter(|&j| {
                let target = &symbols[j];
                scope.is_none_or(|m| target.module == m)
                    && is_trait.is_none_or(|t| t == (target.kind == "trait"))
            });
            let j = matches.next()?;
            (matches.next().is_none() && symbols[j].visibility == "public" && i != j).then_some(j)
        };
        let mut relate_owner = |name: &str, kind| {
            if let Some(j) = resolve(name, kind) {
                links[i].insert(symbols[j].id.clone());
                if source.visibility == "public" {
                    links[j].insert(source.id.clone());
                }
            }
        };
        if let Some(parent) = &source.parent {
            relate_owner(parent, None);
        }
        if source.kind == "impl" {
            let target = if let Some((bound, target)) = source.name.split_once(" for ") {
                relate_owner(bound, Some(true));
                target
            } else {
                &source.name
            };
            relate_owner(crate::frontend::namespaces::base_type(target), Some(false));
        }

        let meta = &source.metadata;
        for bound in &meta.bounds {
            if let Some((_, name)) = bound.split_once(':') {
                if let Some(j) = resolve(name.trim(), Some(true)) {
                    links[i].insert(symbols[j].id.clone());
                }
            }
        }
        for ty in meta
            .parameters
            .iter()
            .chain(&meta.fields)
            .map(|p| &p.ty)
            .chain(&meta.returns)
        {
            visit_types(
                &TypeExpr::parse(ty),
                &|base, state| names.is_some_and(|n| n.has_state(&source.module, base, state)),
                &mut |name| {
                    if !meta.type_parameters.iter().any(|p| p == name) {
                        if let Some(j) = resolve(name, Some(false)) {
                            links[i].insert(symbols[j].id.clone());
                        }
                    }
                },
            );
        }
    }
    for (symbol, ids) in symbols.iter_mut().zip(links) {
        symbol.related = ids.into_iter().collect();
    }
}
