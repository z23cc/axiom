//! Standard library modules written in Axiom (`std_*.ax`), loaded on demand or via `import`.
//! Opaque resources (`JsonDoc`, `HttpRouter`, `Gguf`, `KvCache`, `Tokenizer`) live here as
//! ordinary structs with `impl Drop` + `extern fn` bindings instead of compiler kernel intrinsics.
mod dispatch;
pub(crate) use dispatch::{Resources, call_extern_runtime};

use crate::ast::*;
use crate::opt::generic_types::subst_type_expr;
use crate::opt::shorthand;
use crate::verify::check::Diagnostic;
use crate::verify::expr_ty::classify_try_variants;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};

pub static MODULES: &[(&str, &str)] = &[
    (
        "std_bytes",
        include_str!("../../../../src/stdlib/std_bytes.ax"),
    ),
    (
        "std_codec",
        include_str!("../../../../src/stdlib/std_codec.ax"),
    ),
    (
        "std_collections",
        include_str!("../../../../src/stdlib/std_collections.ax"),
    ),
    (
        "std_compact",
        include_str!("../../../../src/stdlib/std_compact.ax"),
    ),
    ("std_ffi", include_str!("../../../../src/stdlib/std_ffi.ax")),
    (
        "std_gguf",
        include_str!("../../../../src/stdlib/std_gguf.ax"),
    ),
    (
        "std_http",
        include_str!("../../../../src/stdlib/std_http.ax"),
    ),
    (
        "std_json",
        include_str!("../../../../src/stdlib/std_json.ax"),
    ),
    (
        "std_json_value",
        include_str!("../../../../src/stdlib/std_json_value.ax"),
    ),
    ("std_kv", include_str!("../../../../src/stdlib/std_kv.ax")),
    (
        "std_math",
        include_str!("../../../../src/stdlib/std_math.ax"),
    ),
    (
        "std_result",
        include_str!("../../../../src/stdlib/std_result.ax"),
    ),
    (
        "std_tokenizer",
        include_str!("../../../../src/stdlib/std_tokenizer.ax"),
    ),
    (
        "std_tuple",
        include_str!("../../../../src/stdlib/std_tuple.ax"),
    ),
];

pub(crate) fn module_source(name: &str) -> Option<&'static str> {
    MODULES
        .iter()
        .find_map(|&(key, source)| (key == name).then_some(source))
}

pub(crate) fn stamp_stdlib_origin(m: &mut Module, mod_name: &str, trusted_externs: bool) {
    let origin = format!("<stdlib>/{mod_name}");
    if m.pure_modules.remove(&m.name) {
        m.pure_modules.insert(origin.clone());
    }
    let origin = Some(origin);
    for item in &mut m.items {
        match item {
            Item::Struct(s) => s.origin_module = origin.clone(),
            Item::TypeAlias(t) => t.origin_module = origin.clone(),
            Item::Fn(f) => {
                f.origin_module = origin.clone();
                if mod_name == "std_result" && f.name == "__axiom_vec_pop" {
                    // `Vec.pop` itself removes the element.
                    shorthand::unmark_option_reads(&mut f.body);
                }
            }
            Item::ExternFn(ef) => {
                ef.origin_module = origin.clone();
                if trusted_externs {
                    ef.trusted_stdlib = true;
                }
            }
            Item::Impl(im) => {
                for mf in &mut im.methods {
                    mf.origin_module = origin.clone();
                }
            }
            _ => {}
        }
    }
}

fn parsed_stdlib(mod_name: &str) -> Option<&'static Module> {
    auto_modules().get(mod_name)
}

fn auto_modules() -> &'static BTreeMap<&'static str, Module> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<BTreeMap<&'static str, Module>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut m = BTreeMap::new();
        for name in [
            "std_ffi",
            "std_bytes",
            "std_json",
            "std_http",
            "std_gguf",
            "std_kv",
            "std_tokenizer",
            "std_result",
            "std_compact",
            "std_tuple",
        ] {
            if let Some(src) = module_source(name) {
                let mut std_mod = crate::parser::parse_module(src).unwrap_or_else(|e| {
                    panic!("invalid embedded stdlib module {name}: {}", e.message)
                });
                stamp_stdlib_origin(&mut std_mod, name, true);
                m.insert(name, std_mod);
            }
        }
        m
    })
}

pub fn public_impls() -> impl Iterator<Item = &'static ImplDef> {
    auto_modules().values().flat_map(|m| {
        m.items.iter().filter_map(|item| match item {
            Item::Impl(im)
                if im.trait_name.is_empty()
                    && m.public_symbols.contains(&im.target_ty)
                    && !im.target_ty.starts_with("__") =>
            {
                Some(im)
            }
            _ => None,
        })
    })
}

pub fn public_methods(owner: &str) -> impl Iterator<Item = &'static FnDef> + '_ {
    public_impls()
        .filter(move |im| im.target_ty == owner)
        .flat_map(|im| &im.methods)
        .filter(|f| !f.is_priv && !f.name.starts_with("__"))
}

/// The library modules that `is_linked_by_name`.
pub(crate) fn linked_modules() -> impl Iterator<Item = (&'static str, &'static Module)> {
    auto_modules().iter().map(|(name, module)| (*name, module))
}

/// Whether the items of the library module `name` keep their names in every program: `link` and
/// the later passes refer to them by name.
pub(crate) fn is_linked_by_name(name: &str) -> bool {
    parsed_stdlib(name).is_some()
}

/// `m` without the library modules that every user of `m` links again. With only some of their
/// items in `m`, others would be there twice, and a text of `m` would give them to the program,
/// which does not have the rights of the library.
pub fn without_linked(mut m: Module) -> Module {
    let mut program = m.clone();
    (program.items).retain(|item| !library_module(item).is_some_and(is_linked_by_name));
    let again = referenced_items(&program).items;
    let again: BTreeSet<_> = again.iter().filter_map(library_module).collect();
    (m.items).retain(|item| !library_module(item).is_some_and(|name| again.contains(name)));
    m
}

/// The library module that `item` comes from. An enum does not know its module, and an alias stays.
fn library_module(item: &Item) -> Option<&str> {
    let origin = match item {
        Item::Struct(s) => &s.origin_module,
        Item::Fn(f) => &f.origin_module,
        Item::ExternFn(f) => &f.origin_module,
        Item::Impl(im) => &im.methods.first()?.origin_module,
        _ => return None,
    };
    origin.as_deref()?.strip_prefix("<stdlib>/")
}

/// Whether `name` is a public item of a module that `is_linked_by_name`.
pub(crate) fn is_linked_item(name: &str) -> bool {
    let mut modules = auto_modules().values();
    modules.any(|m| m.public_symbols.contains(name))
}

/// Scan `m` for references to standard-library resource types (`Json`/`JsonDoc`, `HttpRouter`,
/// `Gguf`, `KvCache`, `Tokenizer`) and inject only the referenced stdlib `.ax` modules.
/// Idempotent and skips any type already defined in `m`. Also writes out `Some(x)` and the like,
/// here so that no user of a linked module can miss it.
pub fn link_referenced_stdlib(m: &mut Module) {
    let refs = referenced_items(m);
    link(m, refs);
}

/// The module `src` for a test of one back end stage: with what it uses of the library, its short
/// forms written out, and `v[i]` as the call that `mono` makes of it.
pub fn parse_linked(src: &str) -> Result<Module, crate::parser::ParseError> {
    let mut module = crate::parser::parse_module(src)?;
    link_referenced_stdlib(&mut module);
    let tables = module.items.iter().filter_map(|item| match item {
        Item::Table(t) => Some(t.name.clone()),
        _ => None,
    });
    let tables: BTreeSet<_> = tables.collect();
    for item in &mut module.items {
        let Item::Fn(f) = item else { continue };
        crate::opt::walk::each_expr(&mut f.body, &mut |e| {
            if let Expr::TableIndex { table, key, span } = e
                && !tables.contains(table)
            {
                *e = Expr::MethodCall {
                    receiver: table.clone(),
                    method: "get".into(),
                    args: vec![CallArg::read((**key).clone())],
                    span: *span,
                };
            }
            true
        });
    }
    Ok(module)
}

/// Checking an already linked module should not copy every function body.
pub fn with_referenced_stdlib(m: &Module) -> Cow<'_, Module> {
    linked_with_diagnostics(m).0
}

/// `with_referenced_stdlib`, and what is wrong with the uses of `Some(x)` and the like.
pub(crate) fn linked_with_diagnostics(m: &Module) -> (Cow<'_, Module>, Vec<Diagnostic>) {
    let refs = referenced_items(m);
    if refs.items.is_empty() && !refs.shorthand && !crate::opt::generic_types::names_packed_type(m)
    {
        return (Cow::Borrowed(m), Vec::new());
    }
    let mut linked = m.clone();
    let diagnostics = link(&mut linked, refs);
    (Cow::Owned(linked), diagnostics)
}

fn link(m: &mut Module, refs: Referenced) -> Vec<Diagnostic> {
    m.items.extend(refs.items);
    m.pure_modules.extend(refs.pure);
    crate::opt::generic_types::expand_packed_names(m);
    if !refs.hidden.is_empty() {
        return refs.hidden;
    }
    if refs.shorthand {
        shorthand::desugar(m)
    } else {
        Vec::new()
    }
}

/// What the values in the linked `m` hold, for `fix --syntax`.
pub(crate) fn site_types(m: &Module) -> shorthand::Sites {
    let refs = referenced_items(m);
    let mut linked = m.clone();
    linked.items.extend(refs.items);
    crate::opt::generic_types::expand_packed_names(&mut linked);
    shorthand::site_types(&mut linked)
}

struct Referenced {
    items: Vec<Item>,
    /// The enums of the program that `items` would take for the ones of the library.
    hidden: Vec<Diagnostic>,
    pure: BTreeSet<String>,
    /// Whether `Some(x)` or the like is in the module or in `items`.
    shorthand: bool,
}

// Cannot collide with a source name. Both constructors and payload patterns
// require the same desugaring pass after linking their owner types.
const NEEDS_DESUGAR: &str = "$desugar";

/// In the references of a module that needs the enum `name` of the library, also if it has another
/// enum of that name.
fn library_enum(name: &str) -> String {
    format!("$std {name}")
}

pub(crate) const HIDDEN_LIBRARY_ENUM: &str = "HIDDEN_LIBRARY_ENUM";

/// The error for an enum of a program where the library needs its own one.
pub(crate) fn hides_library_enum(own: &TypestateDef) -> Diagnostic {
    let name = &own.name;
    Diagnostic {
        code: HIDDEN_LIBRARY_ENUM.into(),
        severity: "ERROR".into(),
        symbol: name.clone(),
        line: own.span.line,
        col: own.span.col,
        message: format!(
            "this `{name}` hides the one of the standard library, which the program also uses"
        ),
        suggestions: vec![format!(
            "give this enum another name, or only the variants of the standard `{name}`"
        )],
        quick_fix: None,
        auto_patches: Vec::new(),
    }
}

/// Whether a program with `items` needs the enum `name` of the library.
pub(crate) fn needs_library_enum(items: &[Item], name: &str) -> bool {
    let mut m = parsed_stdlib("std_tuple").expect("embedded").clone();
    m.items = items.to_vec();
    references(&m).0.contains(&library_enum(name))
}

/// Whether `Some(x)` and the like can make a value of the enum `name` that `m` defines.
pub(crate) fn has_short_forms(m: &Module, name: &str) -> bool {
    m.items.iter().any(|item| match item {
        Item::Typestate(ts) if ts.name == name => {
            classify_try_variants(name, &ts.variants, &BTreeMap::new()).is_some()
        }
        _ => false,
    })
}

/// Whether the enum `name` that `m` defines can be the one of the library, so that the functions of
/// the library take it and give it. It has the same variants, and no method of it has another type
/// than the one of the library.
pub(crate) fn replaces_library_enum(m: &Module, name: &str) -> bool {
    let library = parsed_stdlib("std_result").expect("embedded");
    let find = |m: &Module| {
        m.items.iter().find_map(|item| match item {
            Item::Typestate(ts) if ts.name == name => Some(ts.clone()),
            _ => None,
        })
    };
    let (Some(own), Some(standard)) = (find(m), find(library)) else {
        return false;
    };
    let renamed = |from: &[String]| {
        let to = standard.type_params.iter().cloned().map(TypeExpr::Named);
        from.iter().cloned().zip(to).collect::<BTreeMap<_, _>>()
    };
    let subst = renamed(&own.type_params);
    let has_variant = |variant: &StateVariant| {
        own.variants.iter().any(|v| {
            let types = v.fields.iter().map(|f| subst_type_expr(&f.ty, &subst));
            v.name == variant.name && types.eq(variant.fields.iter().map(|f| f.ty.clone()))
        })
    };
    let methods = library.items.iter().filter_map(|item| match item {
        Item::Impl(im) if im.target_ty.split('<').next() == Some(name) => Some(&im.methods),
        _ => None,
    });
    let methods: Vec<_> = methods.flatten().collect();
    let same_method = |im: &ImplDef, method: &FnDef| {
        let subst = renamed(&im.type_params);
        let signature = |f: &FnDef, subst: &BTreeMap<String, TypeExpr>| {
            let params = f.params.iter().filter(|p| p.name != "self");
            let params = params.map(|p| (subst_type_expr(&p.ty, subst), p.mode));
            (
                params.collect::<Vec<_>>(),
                subst_type_expr(&f.ret_ty, subst),
            )
        };
        methods.iter().filter(|f| f.name == method.name).all(|f| {
            signature(f, &BTreeMap::new()) == signature(method, &subst)
                && method.uses.is_empty()
                && method.requires.is_empty()
        })
    };
    own.type_params.len() == standard.type_params.len()
        && own.variants.len() == standard.variants.len()
        && standard.variants.iter().all(has_variant)
        && m.items.iter().all(|item| match item {
            Item::Impl(im) if im.target_ty.split('<').next() == Some(name) => {
                im.methods.iter().all(|method| same_method(im, method))
            }
            _ => true,
        })
}

/// What `m` needs from the library, and what these items need in turn.
fn referenced_items(m: &Module) -> Referenced {
    references(m).1
}

fn references(m: &Module) -> (BTreeSet<String>, Referenced) {
    let mut refs = BTreeSet::new();
    collect_refs(&m.items, &mut refs);
    loop {
        let (items, pure) = items_for(m, &refs);
        let known = refs.len();
        collect_refs(items.iter().map(|item| &**item), &mut refs);
        if refs.len() == known {
            let mut of_library = BTreeSet::new();
            collect_refs(items.iter().map(|item| &**item), &mut of_library);
            let own = m.items.iter().filter_map(|item| match item {
                Item::Typestate(ts) => Some(ts),
                _ => None,
            });
            let hidden = own.filter(|ts| {
                matches!(ts.name.as_str(), "Option" | "Result")
                    && of_library.contains(&library_enum(&ts.name))
                    && !replaces_library_enum(m, &ts.name)
            });
            let referenced = Referenced {
                hidden: hidden.map(hides_library_enum).collect(),
                items: items.into_iter().map(Cow::into_owned).collect(),
                pure,
                shorthand: refs.contains(NEEDS_DESUGAR),
            };
            return (refs, referenced);
        }
    }
}

/// The library items that `refs` names and `m` does not have, and the pure modules among them.
fn items_for(m: &Module, refs: &BTreeSet<String>) -> (Vec<Cow<'static, Item>>, BTreeSet<String>) {
    let mut pure = BTreeSet::new();
    let mut extra = Vec::new();

    let mut defined_structs = BTreeSet::new();
    let mut defined_typestates = BTreeSet::new();
    let mut defined_externs = BTreeSet::new();
    let mut defined_aliases = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Struct(s) => {
                defined_structs.insert(s.name.clone());
            }
            Item::Typestate(ts) => {
                defined_typestates.insert(ts.name.clone());
            }
            Item::ExternFn(ef) => {
                defined_externs.insert(ef.name.clone());
            }
            Item::TypeAlias(ta) => {
                defined_aliases.insert(ta.name.clone());
            }
            _ => {}
        }
    }

    // Selectively link built-in compact numeric refinement types (`u8`, `u16`, `u32`, `i32`, `f32`)
    // without clobbering any user-defined alias of the same name.
    if ["u8", "u16", "u32", "i32", "f32"]
        .iter()
        .any(|k| refs.contains(*k) && !defined_aliases.contains(*k))
        && let Some(module) = parsed_stdlib("std_compact")
    {
        for item in &module.items {
            if let Item::TypeAlias(ta) = item
                && refs.contains(&ta.name)
                && defined_aliases.insert(ta.name.clone())
            {
                extra.push(Cow::Borrowed(item));
            }
        }
    }

    // Selectively link standard `Option<T>` and/or `Result<T, E>` (without clobbering any
    // user-defined enum of the same name). The functions also work with an enum of the program that
    // can replace the one of the library.
    let want = |name: &str| {
        refs.contains(name)
            && (!defined_typestates.contains(name)
                || refs.contains(&library_enum(name)) && replaces_library_enum(m, name))
    };
    let (want_option, want_result) = (want("Option"), want("Result"));
    if (want_option || want_result || refs.contains(".clone"))
        && let Some(module) = parsed_stdlib("std_result")
    {
        let own_methods = m.items.iter().filter_map(|item| match item {
            Item::Impl(im) => Some((&im.target_ty, &im.methods)),
            _ => None,
        });
        let own_methods: BTreeSet<_> = own_methods
            .flat_map(|(ty, methods)| {
                let owner = ty.split('<').next().unwrap_or(ty);
                methods.iter().map(move |f| (owner, f.name.as_str()))
            })
            .collect();
        for item in &module.items {
            if let Item::Impl(im) = item
                && let Some(owner) = im.target_ty.split('<').next()
                && im
                    .methods
                    .iter()
                    .any(|f| own_methods.contains(&(owner, &f.name)))
            {
                if want(owner) {
                    let mut im = im.clone();
                    im.methods
                        .retain(|f| !own_methods.contains(&(owner, &f.name)));
                    extra.push(Cow::Owned(Item::Impl(im)));
                }
                continue;
            }
            let keep = match item {
                Item::Fn(f) => f
                    .name
                    .strip_prefix("__axiom_")
                    .and_then(|name| name.split_once('_'))
                    .is_some_and(|(owner, method)| {
                        let wanted = if method == "clone" {
                            true
                        } else if owner == "result" {
                            want_result
                        } else {
                            want_option
                        };
                        wanted && refs.contains(&format!(".{method}"))
                    }),
                Item::Typestate(ts) => want(&ts.name) && !defined_typestates.contains(&ts.name),
                Item::Impl(im) if im.target_ty.starts_with("Option<") => want_option,
                Item::Impl(im) if im.target_ty.starts_with("Result<") => want_result,
                _ => false,
            };
            if keep {
                extra.push(Cow::Borrowed(item));
            }
        }
    }

    // Selectively link built-in Tuple2/Tuple3/Tuple4 generic structs on demand.
    let want_t2 = refs.contains("Tuple2") && !defined_structs.contains("Tuple2");
    let want_t3 = refs.contains("Tuple3") && !defined_structs.contains("Tuple3");
    let want_t4 = refs.contains("Tuple4") && !defined_structs.contains("Tuple4");
    if (want_t2 || want_t3 || want_t4)
        && let Some(module) = parsed_stdlib("std_tuple")
    {
        for item in &module.items {
            if let Item::Struct(s) = item {
                let keep = (s.name == "Tuple2" && want_t2)
                    || (s.name == "Tuple3" && want_t3)
                    || (s.name == "Tuple4" && want_t4);
                if keep && defined_structs.insert(s.name.clone()) {
                    extra.push(Cow::Borrowed(item));
                }
            }
        }
    }

    let wanted = [
        (
            "std_json",
            refs.contains("Json") || refs.contains("JsonDoc") || refs.contains("JsonObj"),
            "JsonDoc",
        ),
        (
            "std_http",
            refs.contains("Http") || refs.contains("HttpRouter"),
            "HttpRouter",
        ),
        ("std_gguf", refs.contains("Gguf"), "Gguf"),
        (
            "std_kv",
            refs.contains("KvCache") || refs.contains("KvStore"),
            "KvCache",
        ),
        (
            "std_bytes",
            refs.contains("Bytes") || refs.contains("BytesError"),
            "Bytes",
        ),
        ("std_tokenizer", refs.contains("Tokenizer"), "Tokenizer"),
    ];

    for (mod_name, needed, sentinel) in wanted {
        if !needed || defined_structs.contains(sentinel) {
            continue;
        }
        let Some(module) = parsed_stdlib(mod_name) else {
            continue;
        };
        pure.extend(module.pure_modules.iter().cloned());
        for item in &module.items {
            match item {
                Item::Struct(s) if !defined_structs.insert(s.name.clone()) => continue,
                Item::ExternFn(ef) if !defined_externs.insert(ef.name.clone()) => continue,
                _ => {}
            }
            extra.push(Cow::Borrowed(item));
        }
    }
    (extra, pure)
}

/// Prune uncalled `<stdlib>/*` helper functions not reachable from `main` (post-monomorphization).
/// Keeps 100% of user functions untouched while avoiding optimizing/emitting unused stdlib methods.
pub fn prune_unused_stdlib_fns(m: &mut Module) {
    use std::collections::VecDeque;
    let mut fn_map: BTreeMap<&str, &FnDef> = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            fn_map.insert(f.name.as_str(), f);
        }
    }
    if !fn_map.contains_key("main") {
        return;
    }

    fn collect_calls_block<'a>(blk: &'a Block, out: &mut Vec<&'a str>) {
        for st in &blk.stmts {
            match st {
                Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                    collect_calls_expr(value, out);
                }
                Stmt::Assign { target, value, .. } => {
                    match target {
                        LValue::Var(..) | LValue::Field { .. } => {}
                        LValue::TableField { key, .. } | LValue::Index { index: key, .. } => {
                            collect_calls_expr(key, out);
                        }
                    }
                    collect_calls_expr(value, out);
                }
                Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                    if let Some(e) = value {
                        collect_calls_expr(e, out);
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    collect_calls_expr(cond, out);
                    collect_calls_block(then_blk, out);
                    if let Some(eb) = else_blk {
                        collect_calls_block(eb, out);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    collect_calls_expr(cond, out);
                    collect_calls_block(body, out);
                }
                Stmt::ForRange {
                    start, end, body, ..
                }
                | Stmt::ParFor {
                    start, end, body, ..
                } => {
                    collect_calls_expr(start, out);
                    collect_calls_expr(end, out);
                    collect_calls_block(body, out);
                }
                Stmt::ForIn { iter, body, .. } => {
                    collect_calls_expr(iter, out);
                    collect_calls_block(body, out);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => {
                    collect_calls_block(body, out);
                }
                Stmt::Break(_) | Stmt::Continue(_) => {}
            }
        }
        if let Some(t) = &blk.tail {
            collect_calls_expr(t, out);
        }
    }

    fn collect_calls_expr<'a>(e: &'a Expr, out: &mut Vec<&'a str>) {
        match e {
            Expr::Call { callee, args, .. } => {
                out.push(callee.as_str());
                for a in args {
                    collect_calls_expr(&a.expr, out);
                }
            }
            Expr::Var(n, _) => out.push(n.as_str()),
            Expr::MethodCall { method, args, .. } => {
                out.push(method.as_str());
                for a in args {
                    collect_calls_expr(&a.expr, out);
                }
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                out.push(method.as_str());
                collect_calls_expr(receiver, out);
                for a in args {
                    collect_calls_expr(&a.expr, out);
                }
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::TableIndex { key: expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Old(expr, _) => collect_calls_expr(expr, out),
            Expr::Binary { lhs, rhs, .. } => {
                collect_calls_expr(lhs, out);
                collect_calls_expr(rhs, out);
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    collect_calls_expr(v, out);
                }
            }
            Expr::VecLit { elems, .. } => {
                for v in elems {
                    collect_calls_expr(v, out);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(ex) = p {
                        collect_calls_expr(ex, out);
                    }
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_calls_expr(cond, out);
                collect_calls_block(then_blk, out);
                collect_calls_block(else_blk, out);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                collect_calls_expr(scrutinee, out);
                for a in arms {
                    if let Some(g) = &a.guard {
                        collect_calls_expr(g, out);
                    }
                    collect_calls_expr(&a.body, out);
                }
            }
            Expr::Closure { body, .. } => collect_calls_expr(body, out),
            Expr::TierRpc { body, .. } => collect_calls_block(body, out),
            Expr::Handle { body, arms, .. } => {
                collect_calls_expr(body, out);
                for a in arms {
                    collect_calls_expr(&a.body, out);
                }
            }
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => {}
        }
    }

    // The lowering finds the type of a receiver later, so the name of a method means the method
    // of every type.
    let mut methods: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for name in fn_map.keys() {
        for (at, _) in name.match_indices("__") {
            methods.entry(&name[at + 2..]).or_default().push(name);
        }
    }

    let mut reachable: BTreeSet<String> = BTreeSet::new();
    let mut wl: VecDeque<String> = VecDeque::new();
    // Seed with all non-stdlib functions so user code is never dropped.
    for item in &m.items {
        if let Item::Fn(f) = item {
            let is_std = f
                .origin_module
                .as_deref()
                .is_some_and(|o| o.starts_with("<stdlib>/"));
            if !is_std && reachable.insert(f.name.clone()) {
                wl.push_back(f.name.clone());
            }
        }
    }
    while let Some(name) = wl.pop_front() {
        if let Some(f) = fn_map.get(name.as_str()) {
            let mut refs = Vec::new();
            collect_calls_block(&f.body, &mut refs);
            for r in refs {
                let function = fn_map.get_key_value(r).map(|(name, _)| name);
                for name in methods.get(r).into_iter().flatten().chain(function) {
                    if reachable.insert(name.to_string()) {
                        wl.push_back(name.to_string());
                    }
                }
            }
        }
    }
    m.items.retain(|it| match it {
        Item::Fn(f)
            if f.origin_module
                .as_deref()
                .is_some_and(|o| o.starts_with("<stdlib>/")) =>
        {
            reachable.contains(&f.name)
        }
        _ => true,
    });
}

fn collect_refs<'a>(items: impl IntoIterator<Item = &'a Item>, out: &mut BTreeSet<String>) {
    for item in items {
        match item {
            Item::Struct(s) => {
                for f in &s.fields {
                    collect_ty_refs(&f.ty, out);
                }
            }
            Item::Table(t) => {
                for f in &t.fields {
                    collect_ty_refs(&f.ty, out);
                }
            }
            Item::Typestate(ts) => {
                for v in &ts.variants {
                    for f in &v.fields {
                        collect_ty_refs(&f.ty, out);
                    }
                }
            }
            Item::Fn(f) => collect_fn_refs(f, out),
            Item::ExternFn(ef) => {
                for p in &ef.params {
                    collect_ty_refs(&p.ty, out);
                }
                collect_ty_refs(&ef.ret_ty, out);
            }
            Item::Test(t) => collect_block_refs(&t.body, out),
            Item::Impl(im) => {
                out.insert(im.target_ty.clone());
                for mf in &im.methods {
                    collect_fn_refs(mf, out);
                }
            }
            Item::Trait(tr) => {
                for ms in &tr.methods {
                    for p in &ms.params {
                        collect_ty_refs(&p.ty, out);
                    }
                    collect_ty_refs(&ms.ret_ty, out);
                }
            }
            Item::TypeAlias(ta) => {
                collect_ty_refs(&ta.base_ty, out);
                collect_expr_refs(&ta.predicate, out);
            }
            Item::Effect(ef) => {
                for op in &ef.ops {
                    for p in &op.params {
                        collect_ty_refs(&p.ty, out);
                    }
                    collect_ty_refs(&op.ret_ty, out);
                }
            }
        }
    }
}

fn collect_fn_refs(f: &FnDef, out: &mut BTreeSet<String>) {
    for p in &f.params {
        collect_ty_refs(&p.ty, out);
    }
    collect_ty_refs(&f.ret_ty, out);
    for e in &f.requires {
        collect_expr_refs(e, out);
    }
    for e in &f.ensures {
        collect_expr_refs(e, out);
    }
    if let Some(d) = &f.decreases {
        collect_expr_refs(d, out);
    }
    collect_block_refs(&f.body, out);
}

fn collect_named_ref(raw: &str, out: &mut BTreeSet<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    out.insert(trimmed.to_string());
    if let Some((base, args)) = crate::opt::generic_types::parse_generic_inst_str(trimmed) {
        out.insert(base);
        for arg in args {
            collect_ty_refs(&arg, out);
        }
    }
}

fn collect_ty_refs(ty: &TypeExpr, out: &mut BTreeSet<String>) {
    match ty {
        TypeExpr::Named(n) => collect_named_ref(n, out),
        TypeExpr::Fn { params, ret, .. } => {
            for param in params {
                collect_ty_refs(param, out);
            }
            collect_ty_refs(ret, out);
        }
        TypeExpr::Typestate(base, arg) => {
            collect_named_ref(base, out);
            collect_named_ref(arg, out);
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => collect_ty_refs(inner, out),
        TypeExpr::Union(alts) => {
            for a in alts {
                collect_ty_refs(a, out);
            }
        }
        _ => {}
    }
}

fn collect_block_refs(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if ty.is_none() && shorthand::is_empty_vec(value) {
                    out.insert(NEEDS_DESUGAR.into());
                }
                if let Some(t) = ty {
                    collect_ty_refs(t, out);
                }
                collect_expr_refs(value, out);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_expr_refs(key, out);
                }
                if shorthand::indexed_field(target).is_some() {
                    out.insert(NEEDS_DESUGAR.into());
                }
                collect_expr_refs(value, out);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                collect_expr_refs(v, out);
            }
            Stmt::ExprStmt { expr, .. } => collect_expr_refs(expr, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_expr_refs(cond, out);
                collect_block_refs(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_block_refs(eb, out);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                for e in std::iter::once(cond).chain(invariants).chain(decreases) {
                    collect_expr_refs(e, out);
                }
                collect_block_refs(body, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_expr_refs(iter, out);
                collect_block_refs(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_expr_refs(start, out);
                collect_expr_refs(end, out);
                collect_block_refs(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_block_refs(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_expr_refs(t, out);
    }
}

fn collect_pattern_refs(pattern: &Pattern, out: &mut BTreeSet<String>) {
    match pattern {
        Pattern::Variant {
            typestate, payload, ..
        } => {
            if let Some(owner) = shorthand::pattern_enum(typestate) {
                need_enum(owner, out);
                out.insert(NEEDS_DESUGAR.into());
            } else {
                if *payload {
                    out.insert(NEEDS_DESUGAR.into());
                }
                collect_named_ref(typestate, out);
            }
        }
        Pattern::Tuple(patterns) | Pattern::Or(patterns) => {
            for pattern in patterns {
                collect_pattern_refs(pattern, out);
            }
        }
        _ => {}
    }
}

fn need_enum(name: &str, out: &mut BTreeSet<String>) {
    out.insert(name.into());
    out.insert(library_enum(name));
}

fn collect_expr_refs(e: &Expr, out: &mut BTreeSet<String>) {
    if let Expr::Var(name, _)
    | Expr::Call { callee: name, .. }
    | Expr::MethodCall { receiver: name, .. } = e
        && let Some(owner) = shorthand::enum_of(name)
    {
        need_enum(owner, out);
        out.insert(NEEDS_DESUGAR.into());
    }
    if shorthand::is_below_zero(e) {
        out.insert(NEEDS_DESUGAR.into());
    }
    if let Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. } = e {
        if shorthand::element_method(method).is_some() {
            out.insert(NEEDS_DESUGAR.into());
        }
        if shorthand::is_text_call(e) {
            out.insert(NEEDS_DESUGAR.into());
            if let Some(helper) = shorthand::helper_of(method) {
                need_enum("Option", out);
                out.insert(format!(".{helper}"));
            }
        }
        if shorthand::is_demanding(e) {
            out.insert(NEEDS_DESUGAR.into());
        }
        if shorthand::outside_read(e).is_some() {
            need_enum("Option", out);
            out.insert(NEEDS_DESUGAR.into());
            out.insert(format!(".{method}"));
        }
        if let Some(method) = option_read(method) {
            need_enum("Option", out);
            out.insert(NEEDS_DESUGAR.into());
            out.insert(format!(".{method}"));
        }
        match method.as_str() {
            "find_byte_opt" => {
                need_enum("Option", out);
                out.insert(format!(".{method}"));
            }
            "map" | "map_err" | "and_then" | "clone" => {
                out.insert(format!(".{method}"));
            }
            _ => {}
        }
    }
    match e {
        Expr::MethodCall { receiver, args, .. } => {
            collect_named_ref(receiver, out);
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_expr_refs(receiver, out);
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_expr_refs(&a.expr, out);
            }
        }
        Expr::StructLit { name, fields, .. } => {
            collect_named_ref(name, out);
            for (_, v) in fields {
                collect_expr_refs(v, out);
            }
        }
        Expr::VariantLit {
            typestate, fields, ..
        } => {
            collect_named_ref(typestate, out);
            for (_, v) in fields {
                collect_expr_refs(v, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_refs(lhs, out);
            collect_expr_refs(rhs, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_expr_refs(expr, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_refs(cond, out);
            collect_block_refs(then_blk, out);
            collect_block_refs(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_refs(scrutinee, out);
            for a in arms {
                collect_pattern_refs(&a.pattern, out);
                if let Some(g) = &a.guard {
                    collect_expr_refs(g, out);
                }
                collect_expr_refs(&a.body, out);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_expr_refs(body, out);
            for a in arms {
                collect_expr_refs(&a.body, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_expr_refs(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            if shorthand::is_empty_vec(e) {
                out.insert(NEEDS_DESUGAR.into());
            }
            for ex in elems {
                collect_expr_refs(ex, out);
            }
        }
        Expr::Closure { body, .. } => collect_expr_refs(body, out),
        Expr::TierRpc { body, .. } => collect_block_refs(body, out),
        _ => {}
    }
}

// Interpreter pointers:
// Every foreign pointer stores its typed C release function so both deterministic Axiom `Drop`
// (`take_raw`) and fault-unwind / Rust `Drop` fallback release the allocation at most once.
#[derive(Debug)]
pub struct ForeignPtr {
    ptr: AtomicPtr<c_void>,
    drop_fn: unsafe extern "C" fn(*mut c_void),
}

impl PartialEq for ForeignPtr {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl ForeignPtr {
    pub(crate) fn allocate(bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            ptr: AtomicPtr::new(unsafe { crate::backend::jit_rt::malloc(bytes) }),
            drop_fn: crate::backend::jit_rt::free,
        })
    }

    pub(crate) fn from_opaque(
        raw: *mut c_void,
        drop_fn: unsafe extern "C" fn(*mut c_void),
    ) -> Arc<Self> {
        Arc::new(Self {
            ptr: AtomicPtr::new(raw),
            drop_fn,
        })
    }

    pub(crate) fn raw(&self) -> *mut c_void {
        self.ptr.load(Ordering::Acquire)
    }

    pub(crate) fn take_raw(&self) -> *mut c_void {
        self.ptr.swap(std::ptr::null_mut(), Ordering::AcqRel)
    }

    pub(crate) fn release(&self) {
        let ptr = self.ptr.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !ptr.is_null() {
            unsafe {
                (self.drop_fn)(ptr);
            }
        }
    }
}

impl Drop for ForeignPtr {
    fn drop(&mut self) {
        self.release();
    }
}
