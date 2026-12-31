use super::*;
use crate::opt::generic_types::parse_generic_inst_str;

// Check the linked declarations before specialization can discard unused generic functions.
pub(super) fn check(m: &Module) -> Vec<Diagnostic> {
    let mut types = BTreeSet::from([
        "Vec",
        "Map",
        "StrMap",
        "Channel",
        "Tensor",
        "StrBuf",
        "Ptr",
        "HttpHandler",
    ]);
    let mut enums = BTreeMap::new();
    for item in &m.items {
        types.insert(match item {
            Item::Struct(s) => &s.name,
            Item::TypeAlias(a) => &a.name,
            Item::Table(t) => &t.name,
            Item::Typestate(t) => {
                enums.insert(t.name.as_str(), t);
                &t.name
            }
            _ => continue,
        });
    }

    // A merged workspace has no pending imports. In a standalone file, an unloaded
    // user module may supply unqualified names or names under its own qualifier.
    let mut pending = BTreeSet::new();
    let mut imported = BTreeSet::new();
    for spec in &m.imports {
        let (path, alias) = crate::workspace::parse_import_spec(spec);
        let qualifier = alias.unwrap_or_else(|| path.rsplit("::").next().unwrap());
        let Some(source) = crate::stdlib::module_source(path) else {
            pending.insert(qualifier);
            continue;
        };
        let module = crate::parser::parse_module(source).expect("embedded standard library");
        for item in &module.items {
            let name = match item {
                Item::Struct(s) => &s.name,
                Item::TypeAlias(a) => &a.name,
                Item::Table(t) => &t.name,
                Item::Typestate(t) => &t.name,
                _ => continue,
            };
            if !module.private_symbols.contains(name) {
                imported.insert(name.clone());
                imported.insert(format!("{qualifier}::{name}"));
            }
        }
    }

    let mut errors = Vec::new();
    let mut signature = |name: &str,
                         span: Span,
                         params: &[Param],
                         ret: &TypeExpr,
                         scope: &[String],
                         method: bool| {
        for (ty, place) in params.iter().map(|p| (&p.ty, p.span)).chain([(ret, span)]) {
            visit(ty, &enums, &mut |id| {
                let unresolved = match id.split_once("::") {
                    Some((module, _)) => pending.contains(module),
                    None => !pending.is_empty(),
                };
                if unresolved
                    || imported.contains(id)
                    || types.contains(id)
                    || scope.iter().any(|t| t == id)
                    || (method && id == "Self")
                {
                    return;
                }
                errors.push(Diagnostic {
                    code: "UNKNOWN_TYPE".into(),
                    severity: "ERROR".into(),
                    symbol: name.into(),
                    line: place.line,
                    col: place.col,
                    message: format!("unknown type '{id}' in signature of '{name}'"),
                    suggestions: vec![],
                    quick_fix: None,
                    auto_patches: vec![],
                });
            });
        }
    };
    for item in &m.items {
        match item {
            Item::Fn(f) => signature(&f.name, f.span, &f.params, &f.ret_ty, &f.type_params, false),
            Item::ExternFn(f) => signature(&f.name, f.span, &f.params, &f.ret_ty, &[], false),
            Item::Impl(i) => {
                for f in &i.methods {
                    signature(&f.name, f.span, &f.params, &f.ret_ty, &i.type_params, true);
                }
            }
            Item::Trait(t) => {
                for f in &t.methods {
                    signature(&f.name, f.span, &f.params, &f.ret_ty, &[], true);
                }
            }
            _ => {}
        }
    }
    errors
}

fn visit(ty: &TypeExpr, enums: &BTreeMap<&str, &TypestateDef>, check: &mut impl FnMut(&str)) {
    match ty {
        TypeExpr::Named(raw) => {
            if let Some((base, args)) = parse_generic_inst_str(raw) {
                check(&base);
                if let [TypeExpr::Named(state)] = args.as_slice() {
                    if enums.get(base.as_str()).is_some_and(|t| t.has_state(state)) {
                        return;
                    }
                }
                for arg in args {
                    visit(&arg, enums, check);
                }
            } else {
                check(raw);
            }
        }
        // The parser also represents Box<T> as a typestate when T is a single identifier.
        TypeExpr::Typestate(base, arg) => {
            check(base);
            if !enums.get(base.as_str()).is_some_and(|t| t.has_state(arg)) {
                check(arg);
            }
        }
        TypeExpr::Key(table) => check(table),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => visit(inner, enums, check),
        TypeExpr::Fn { params, ret, .. } => {
            for param in params {
                visit(param, enums, check);
            }
            visit(ret, enums, check);
        }
        TypeExpr::Union(items) => {
            for item in items {
                visit(item, enums, check);
            }
        }
        TypeExpr::I64
        | TypeExpr::U64
        | TypeExpr::F64
        | TypeExpr::Bool
        | TypeExpr::Str
        | TypeExpr::Unit => {}
    }
}
