//! True Multi-File Module Namespaces (`mod::sym` + Collision-Free Module Merging).
//!
//! When multiple `.ax` modules are loaded in a workspace:
//! - Non-colliding symbols retain their canonical name (so unqualified calls AND `mod::sym`
//!   qualified calls both resolve cleanly with 100% backward compatibility).
//! - Colliding symbols defined in non-entry modules are hygienically mangled to `<mod>__<sym>`,
//!   rewriting all intra-module references inside `<mod>` and all explicit `<mod>::<sym>`
//!   references across the entire workspace.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub fn merge_namespaced_modules(
    entry: &str,
    files: &BTreeMap<String, (PathBuf, String, Module)>,
) -> Module {
    merge_namespaced_modules_with_aliases(entry, files, &BTreeMap::new())
}

pub fn merge_namespaced_modules_with_aliases(
    entry: &str,
    files: &BTreeMap<String, (PathBuf, String, Module)>,
    import_aliases: &BTreeMap<(String, String), String>,
) -> Module {
    // 1. Collect symbol definitions per module and detect cross-module collisions.
    let mut mod_defs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut def_count: BTreeMap<String, usize> = BTreeMap::new();
    for (mname, (_, _, m)) in files {
        let mut syms = BTreeSet::new();
        for it in &m.items {
            if let Some(sname) = top_symbol_name(it) {
                if syms.insert(sname.clone()) {
                    *def_count.entry(sname).or_insert(0) += 1;
                }
            }
        }
        mod_defs.insert(mname.clone(), syms);
    }

    // 1b. Determine private symbols per module (`priv` OR non-`pub` when module opts into `pub` exports!)
    let mut mod_private: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut sym_owner: BTreeMap<String, String> = BTreeMap::new();
    for (mname, (_, _, m)) in files {
        let mut privs = m.private_symbols.clone();
        if !m.public_symbols.is_empty() {
            if let Some(defs) = mod_defs.get(mname) {
                for sym in defs {
                    if !m.public_symbols.contains(sym) {
                        privs.insert(sym.clone());
                    }
                }
            }
        }
        mod_private.insert(mname.clone(), privs);
        if let Some(defs) = mod_defs.get(mname) {
            for sym in defs {
                if def_count.get(sym).copied().unwrap_or(0) == 1 {
                    sym_owner.insert(sym.clone(), mname.clone());
                }
            }
        }
    }

    // 2. Build canonical resolution map: (module_name, sym) -> merged_name.
    //    - If `def_count[sym] == 1`: keep `sym` unmangled; `mod::sym` -> `sym`.
    //    - If `def_count[sym] > 1`:
    //        - non-entry module `M`: rename `sym` -> `M__sym`.
    //        - entry module `E`: keep `sym` unmangled (so `main` and local helpers stay clean).
    let mut global_qual_map: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut per_mod_local_map: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (mname, syms) in &mod_defs {
        let mut local_map = BTreeMap::new();
        for sym in syms {
            let collided = def_count.get(sym).copied().unwrap_or(0) > 1;
            let canonical = if collided && mname != entry {
                format!("{}__{}", mname, sym)
            } else {
                sym.clone()
            };
            global_qual_map.insert((mname.clone(), sym.clone()), canonical.clone());
            if canonical != *sym {
                local_map.insert(sym.clone(), canonical);
            }
        }
        per_mod_local_map.insert(mname.clone(), local_map);
    }

    // 3. Rewrite every module cleanly and merge in deterministic order (imports first, entry last).
    let mut items = Vec::new();
    let mut test_count: BTreeMap<String, usize> = BTreeMap::new();
    for (_, _, m) in files.values() {
        let names: BTreeSet<&String> = m
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Test(t) => Some(&t.name),
                _ => None,
            })
            .collect();
        for name in names {
            *test_count.entry(name.clone()).or_insert(0) += 1;
        }
    }

    let mut ordered_mods: Vec<&String> = files.keys().filter(|k| k.as_str() != entry).collect();
    if files.contains_key(entry) {
        if let Some(ek) = files.keys().find(|k| k.as_str() == entry) {
            ordered_mods.push(ek);
        }
    }

    let mut visibility_violations = Vec::new();
    for mname in ordered_mods {
        let (_, _, orig_mod) = &files[mname];
        let local_defs = mod_defs.get(mname).cloned().unwrap_or_default();
        // Expand per-caller alias map (`m::sym` or `pkg::sub::sym` -> target module's canonical sym)
        let mut caller_qual_map = global_qual_map.clone();
        let mut caller_alias_targets: BTreeMap<String, String> = BTreeMap::new();
        for ((caller, alias_key), target_mod) in import_aliases {
            if caller == mname {
                caller_alias_targets.insert(alias_key.clone(), target_mod.clone());
                if let Some(target_syms) = mod_defs.get(target_mod) {
                    for sym in target_syms {
                        if let Some(canon) = global_qual_map.get(&(target_mod.clone(), sym.clone()))
                        {
                            caller_qual_map.insert((alias_key.clone(), sym.clone()), canon.clone());
                        }
                    }
                }
            }
        }
        check_module_visibility(
            mname,
            &orig_mod.items,
            &local_defs,
            &mod_private,
            &sym_owner,
            &caller_alias_targets,
            &mut visibility_violations,
        );
        let mut cloned = orig_mod.clone();
        let local_map = per_mod_local_map.get(mname).cloned().unwrap_or_default();
        rewrite_module_items(&mut cloned.items, &local_map, &caller_qual_map);
        for it in &mut cloned.items {
            if let Item::Test(t) = it {
                if mname != entry && test_count[&t.name] > 1 {
                    t.name = format!("{mname}::{}", t.name);
                }
            }
        }
        // Two items of one module with the same name both stay, for the checker to report.
        items.append(&mut cloned.items);
    }

    Module {
        name: entry.to_string(),
        imports: Vec::new(),
        items,
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        visibility_violations,
    }
}

fn check_module_visibility(
    caller_mod: &str,
    items: &[Item],
    local_defs: &BTreeSet<String>,
    mod_private: &BTreeMap<String, BTreeSet<String>>,
    sym_owner: &BTreeMap<String, String>,
    alias_targets: &BTreeMap<String, String>,
    out: &mut Vec<VisibilityViolation>,
) {
    let check_ref = |raw: &str, span: Span, out: &mut Vec<VisibilityViolation>| {
        let base = raw.split('<').next().unwrap_or(raw);
        if let Some((raw_tmod, sym)) = base.rsplit_once("::") {
            let tmod = alias_targets
                .get(raw_tmod)
                .map(String::as_str)
                .unwrap_or(raw_tmod);
            if tmod != caller_mod && mod_private.get(tmod).is_some_and(|ps| ps.contains(sym)) {
                out.push(VisibilityViolation {
                    caller_module: caller_mod.to_string(),
                    target_module: tmod.to_string(),
                    symbol: sym.to_string(),
                    span,
                });
            }
        } else if !local_defs.contains(base) {
            if let Some(owner) = sym_owner.get(base) {
                if owner != caller_mod && mod_private.get(owner).is_some_and(|ps| ps.contains(base))
                {
                    out.push(VisibilityViolation {
                        caller_module: caller_mod.to_string(),
                        target_module: owner.clone(),
                        symbol: base.to_string(),
                        span,
                    });
                }
            }
        }
    };

    fn walk_expr(
        e: &Expr,
        check_ref: &impl Fn(&str, Span, &mut Vec<VisibilityViolation>),
        out: &mut Vec<VisibilityViolation>,
    ) {
        match e {
            Expr::Call { callee, args, span } => {
                check_ref(callee, *span, out);
                for a in args {
                    walk_expr(&a.expr, check_ref, out);
                }
            }
            Expr::StructLit { name, fields, span } => {
                check_ref(name, *span, out);
                for (_, v) in fields {
                    walk_expr(v, check_ref, out);
                }
            }
            Expr::VariantLit {
                typestate,
                fields,
                span,
                ..
            } => {
                check_ref(typestate, *span, out);
                for (_, v) in fields {
                    walk_expr(v, check_ref, out);
                }
            }
            Expr::MethodCall {
                receiver,
                args,
                span,
                ..
            } => {
                if receiver.contains("::") {
                    check_ref(receiver, *span, out);
                }
                for a in args {
                    walk_expr(&a.expr, check_ref, out);
                }
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                walk_expr(receiver, check_ref, out);
                for a in args {
                    walk_expr(&a.expr, check_ref, out);
                }
            }
            Expr::Var(n, span) if n.contains("::") => check_ref(n, *span, out),
            Expr::Binary { lhs, rhs, .. } => {
                walk_expr(lhs, check_ref, out);
                walk_expr(rhs, check_ref, out);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => walk_expr(expr, check_ref, out),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                walk_expr(cond, check_ref, out);
                walk_block(then_blk, check_ref, out);
                walk_block(else_blk, check_ref, out);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                walk_expr(scrutinee, check_ref, out);
                for a in arms {
                    if let Some(g) = &a.guard {
                        walk_expr(g, check_ref, out);
                    }
                    walk_expr(&a.body, check_ref, out);
                }
            }
            Expr::Handle { body, arms, .. } => {
                walk_expr(body, check_ref, out);
                for a in arms {
                    walk_expr(&a.body, check_ref, out);
                }
            }
            Expr::Closure { body, .. } => walk_expr(body, check_ref, out),
            Expr::VecLit { elems, .. } => {
                for el in elems {
                    walk_expr(el, check_ref, out);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(ex) = p {
                        walk_expr(ex, check_ref, out);
                    }
                }
            }
            _ => {}
        }
    }

    fn walk_block(
        b: &Block,
        check_ref: &impl Fn(&str, Span, &mut Vec<VisibilityViolation>),
        out: &mut Vec<VisibilityViolation>,
    ) {
        for s in &b.stmts {
            match s {
                Stmt::Let { value, .. }
                | Stmt::Assign { value, .. }
                | Stmt::ExprStmt { expr: value, .. } => walk_expr(value, check_ref, out),
                Stmt::Return { value: Some(v), .. } => walk_expr(v, check_ref, out),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    walk_expr(cond, check_ref, out);
                    walk_block(then_blk, check_ref, out);
                    if let Some(eb) = else_blk {
                        walk_block(eb, check_ref, out);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    walk_expr(cond, check_ref, out);
                    walk_block(body, check_ref, out);
                }
                Stmt::ForRange {
                    start, end, body, ..
                }
                | Stmt::ParFor {
                    start, end, body, ..
                } => {
                    walk_expr(start, check_ref, out);
                    walk_expr(end, check_ref, out);
                    walk_block(body, check_ref, out);
                }
                Stmt::ForIn { iter, body, .. } => {
                    walk_expr(iter, check_ref, out);
                    walk_block(body, check_ref, out);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => walk_block(body, check_ref, out),
                _ => {}
            }
        }
        if let Some(ref t) = b.tail {
            walk_expr(t, check_ref, out);
        }
    }

    for it in items {
        match it {
            Item::Fn(f) => walk_block(&f.body, &check_ref, out),
            Item::Test(t) => walk_block(&t.body, &check_ref, out),
            Item::Impl(im) => {
                for m in &im.methods {
                    walk_block(&m.body, &check_ref, out);
                }
            }
            _ => {}
        }
    }
}

fn top_symbol_name(it: &Item) -> Option<String> {
    match it {
        Item::Struct(s) => Some(s.name.clone()),
        Item::Table(t) => Some(t.name.clone()),
        Item::Typestate(ts) => Some(ts.name.clone()),
        Item::Effect(ef) => Some(ef.name.clone()),
        Item::Fn(f) => Some(f.name.clone()),
        Item::ExternFn(ef) => Some(ef.name.clone()),
        Item::TypeAlias(td) => Some(td.name.clone()),
        Item::Trait(tr) => Some(tr.name.clone()),
        Item::Test(_) | Item::Impl(_) => None,
    }
}

fn resolve_name(
    raw: &str,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    shadowed: &BTreeSet<String>,
) -> String {
    // Handle generic wrappers like `billing::Pair<u64,f64>` or `Vec<billing::Record>`
    if let Some(lt) = raw.find('<') {
        if raw.ends_with('>') {
            let base = &raw[..lt];
            let inner = &raw[lt + 1..raw.len() - 1];
            let new_base = resolve_plain_name(base, local_map, qual_map, shadowed);
            let args: Vec<String> = split_top_level(inner, ',')
                .into_iter()
                .map(|a| {
                    let mut ty = TypeExpr::parse(a);
                    rewrite_type(&mut ty, local_map, qual_map);
                    ty.display()
                })
                .collect();
            return format!("{}<{}>", new_base, args.join(","));
        }
    }
    resolve_plain_name(raw, local_map, qual_map, shadowed)
}

fn resolve_plain_name(
    raw: &str,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    shadowed: &BTreeSet<String>,
) -> String {
    if let Some((m, s)) = raw.rsplit_once("::") {
        if let Some(mapped) = qual_map.get(&(m.to_string(), s.to_string())) {
            return mapped.clone();
        }
        return raw.to_string();
    }
    if shadowed.contains(raw) {
        return raw.to_string();
    }
    local_map
        .get(raw)
        .cloned()
        .unwrap_or_else(|| raw.to_string())
}

fn rewrite_type(
    ty: &mut TypeExpr,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
) {
    let empty = BTreeSet::new();
    match ty {
        TypeExpr::Named(n) => {
            *n = resolve_name(n, local_map, qual_map, &empty);
        }
        TypeExpr::Key(t) => {
            *t = resolve_plain_name(t, local_map, qual_map, &empty);
        }
        TypeExpr::Typestate(ts, v) => {
            *ts = resolve_plain_name(ts, local_map, qual_map, &empty);
            *v = resolve_name(v, local_map, qual_map, &empty);
        }
        TypeExpr::Union(items) => {
            for it in items {
                rewrite_type(it, local_map, qual_map);
            }
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            rewrite_type(inner, local_map, qual_map);
        }
        _ => {}
    }
}

fn rewrite_module_items(
    items: &mut [Item],
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
) {
    let empty = BTreeSet::new();
    for it in items {
        match it {
            Item::Struct(s) => {
                s.name = resolve_plain_name(&s.name, local_map, qual_map, &empty);
                for f in &mut s.fields {
                    rewrite_type(&mut f.ty, local_map, qual_map);
                }
            }
            Item::Table(t) => {
                t.name = resolve_plain_name(&t.name, local_map, qual_map, &empty);
                for f in &mut t.fields {
                    rewrite_type(&mut f.ty, local_map, qual_map);
                }
            }
            Item::Typestate(ts) => {
                ts.name = resolve_plain_name(&ts.name, local_map, qual_map, &empty);
                for v in &mut ts.variants {
                    for f in &mut v.fields {
                        rewrite_type(&mut f.ty, local_map, qual_map);
                    }
                }
            }
            Item::Effect(ef) => {
                ef.name = resolve_plain_name(&ef.name, local_map, qual_map, &empty);
                for op in &mut ef.ops {
                    for p in &mut op.params {
                        rewrite_type(&mut p.ty, local_map, qual_map);
                    }
                    rewrite_type(&mut op.ret_ty, local_map, qual_map);
                }
            }
            Item::ExternFn(ef) => {
                ef.name = resolve_plain_name(&ef.name, local_map, qual_map, &empty);
                for p in &mut ef.params {
                    rewrite_type(&mut p.ty, local_map, qual_map);
                }
                rewrite_type(&mut ef.ret_ty, local_map, qual_map);
            }
            Item::TypeAlias(td) => {
                td.name = resolve_plain_name(&td.name, local_map, qual_map, &empty);
                rewrite_type(&mut td.base_ty, local_map, qual_map);
                rewrite_expr(&mut td.predicate, local_map, qual_map, &empty);
            }
            Item::Trait(tr) => {
                tr.name = resolve_plain_name(&tr.name, local_map, qual_map, &empty);
                for m in &mut tr.methods {
                    for p in &mut m.params {
                        rewrite_type(&mut p.ty, local_map, qual_map);
                    }
                    rewrite_type(&mut m.ret_ty, local_map, qual_map);
                }
            }
            Item::Impl(im) => {
                if !im.trait_name.is_empty() {
                    im.trait_name = resolve_plain_name(&im.trait_name, local_map, qual_map, &empty);
                }
                im.target_ty = resolve_plain_name(&im.target_ty, local_map, qual_map, &empty);
                for mf in &mut im.methods {
                    rewrite_fn(mf, local_map, qual_map, false);
                }
            }
            Item::Fn(f) => {
                rewrite_fn(f, local_map, qual_map, true);
            }
            Item::Test(t) => {
                let mut sh = BTreeSet::new();
                rewrite_block(&mut t.body, local_map, qual_map, &mut sh);
            }
        }
    }
}

fn rewrite_fn(
    f: &mut FnDef,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    rename_fn_name: bool,
) {
    let empty = BTreeSet::new();
    if rename_fn_name {
        f.name = resolve_plain_name(&f.name, local_map, qual_map, &empty);
    }
    let mut shadowed = BTreeSet::new();
    for p in &mut f.params {
        rewrite_type(&mut p.ty, local_map, qual_map);
        shadowed.insert(p.name.clone());
    }
    rewrite_type(&mut f.ret_ty, local_map, qual_map);
    for u in &mut f.uses {
        *u = resolve_plain_name(u, local_map, qual_map, &empty);
    }
    for req in &mut f.requires {
        rewrite_expr(req, local_map, qual_map, &shadowed);
    }
    let mut ens_sh = shadowed.clone();
    if let Some(ref b) = f.ensures_bind {
        ens_sh.insert(b.clone());
    }
    for ens in &mut f.ensures {
        rewrite_expr(ens, local_map, qual_map, &ens_sh);
    }
    if let Some(ref mut dec) = f.decreases {
        rewrite_expr(dec, local_map, qual_map, &shadowed);
    }
    rewrite_block(&mut f.body, local_map, qual_map, &mut shadowed);
}

fn rewrite_block(
    blk: &mut Block,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    shadowed: &mut BTreeSet<String>,
) {
    let mut cur_sh = shadowed.clone();
    for s in &mut blk.stmts {
        rewrite_stmt(s, local_map, qual_map, &mut cur_sh);
    }
    if let Some(ref mut tail) = blk.tail {
        rewrite_expr(tail, local_map, qual_map, &cur_sh);
    }
}

fn rewrite_stmt(
    stmt: &mut Stmt,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    shadowed: &mut BTreeSet<String>,
) {
    match stmt {
        Stmt::Let {
            name, ty, value, ..
        } => {
            if let Some(t) = ty {
                rewrite_type(t, local_map, qual_map);
            }
            rewrite_expr(value, local_map, qual_map, shadowed);
            shadowed.insert(name.clone());
        }
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::TableField { table, key, .. } => {
                    *table = resolve_plain_name(table, local_map, qual_map, shadowed);
                    rewrite_expr(key, local_map, qual_map, shadowed);
                }
                LValue::Index { index, .. } => {
                    rewrite_expr(index, local_map, qual_map, shadowed);
                }
                _ => {}
            }
            rewrite_expr(value, local_map, qual_map, shadowed);
        }
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                rewrite_expr(v, local_map, qual_map, shadowed);
            }
        }
        Stmt::Fail { message, .. } => {
            if let Some(m) = message {
                rewrite_expr(m, local_map, qual_map, shadowed);
            }
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            rewrite_expr(cond, local_map, qual_map, shadowed);
            rewrite_block(then_blk, local_map, qual_map, shadowed);
            if let Some(eb) = else_blk {
                rewrite_block(eb, local_map, qual_map, shadowed);
            }
        }
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            ..
        } => {
            rewrite_expr(cond, local_map, qual_map, shadowed);
            for inv in invariants {
                rewrite_expr(inv, local_map, qual_map, shadowed);
            }
            if let Some(d) = decreases {
                rewrite_expr(d, local_map, qual_map, shadowed);
            }
            rewrite_block(body, local_map, qual_map, shadowed);
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        }
        | Stmt::ParFor {
            var,
            start,
            end,
            body,
            ..
        } => {
            rewrite_expr(start, local_map, qual_map, shadowed);
            rewrite_expr(end, local_map, qual_map, shadowed);
            let mut inner = shadowed.clone();
            inner.insert(var.clone());
            rewrite_block(body, local_map, qual_map, &mut inner);
        }
        Stmt::ForIn {
            var, iter, body, ..
        } => {
            rewrite_expr(iter, local_map, qual_map, shadowed);
            let mut inner = shadowed.clone();
            inner.insert(var.clone());
            rewrite_block(body, local_map, qual_map, &mut inner);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            rewrite_block(body, local_map, qual_map, shadowed);
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::ExprStmt { expr, .. } => {
            rewrite_expr(expr, local_map, qual_map, shadowed);
        }
    }
}

fn rewrite_expr(
    e: &mut Expr,
    local_map: &BTreeMap<String, String>,
    qual_map: &BTreeMap<(String, String), String>,
    shadowed: &BTreeSet<String>,
) {
    let empty = BTreeSet::new();
    match e {
        Expr::Var(n, _) => {
            // Qualified function/value reference (e.g. passed to `router.route_fn`)
            if n.contains("::") {
                *n = resolve_name(n, local_map, qual_map, shadowed);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_expr(lhs, local_map, qual_map, shadowed);
            rewrite_expr(rhs, local_map, qual_map, shadowed);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            rewrite_expr(expr, local_map, qual_map, shadowed);
        }
        Expr::TableIndex { table, key, .. } => {
            *table = resolve_plain_name(table, local_map, qual_map, shadowed);
            rewrite_expr(key, local_map, qual_map, shadowed);
        }
        Expr::StructLit { name, fields, .. } => {
            *name = resolve_name(name, local_map, qual_map, &empty);
            for (_, v) in fields {
                rewrite_expr(v, local_map, qual_map, shadowed);
            }
        }
        Expr::VariantLit {
            typestate, fields, ..
        } => {
            *typestate = resolve_name(typestate, local_map, qual_map, &empty);
            for (_, v) in fields {
                rewrite_expr(v, local_map, qual_map, shadowed);
            }
        }
        Expr::Call { callee, args, .. } => {
            *callee = resolve_plain_name(callee, local_map, qual_map, &empty);
            for a in args {
                rewrite_expr(&mut a.expr, local_map, qual_map, shadowed);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if !shadowed.contains(receiver) {
                *receiver = resolve_name(receiver, local_map, qual_map, shadowed);
            }
            for a in args {
                rewrite_expr(&mut a.expr, local_map, qual_map, shadowed);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            rewrite_expr(receiver, local_map, qual_map, shadowed);
            for a in args {
                rewrite_expr(&mut a.expr, local_map, qual_map, shadowed);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            rewrite_expr(scrutinee, local_map, qual_map, shadowed);
            for arm in arms {
                let mut arm_sh = shadowed.clone();
                fn rewrite_pat(
                    pat: &mut Pattern,
                    local_map: &BTreeMap<String, String>,
                    qual_map: &BTreeMap<(String, String), String>,
                    empty: &BTreeSet<String>,
                    arm_sh: &mut BTreeSet<String>,
                ) {
                    match pat {
                        Pattern::Variant {
                            typestate, bind, ..
                        } => {
                            *typestate = resolve_name(typestate, local_map, qual_map, empty);
                            if let Some(b) = bind {
                                arm_sh.insert(b.clone());
                            }
                        }
                        Pattern::Bind(b) => {
                            arm_sh.insert(b.clone());
                        }
                        Pattern::Tuple(ps) | Pattern::Or(ps) => {
                            for p in ps {
                                rewrite_pat(p, local_map, qual_map, empty, arm_sh);
                            }
                        }
                        _ => {}
                    }
                }
                rewrite_pat(&mut arm.pattern, local_map, qual_map, &empty, &mut arm_sh);
                if let Some(g) = &mut arm.guard {
                    rewrite_expr(g, local_map, qual_map, &arm_sh);
                }
                rewrite_expr(&mut arm.body, local_map, qual_map, &arm_sh);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            rewrite_expr(cond, local_map, qual_map, shadowed);
            let mut sh1 = shadowed.clone();
            rewrite_block(then_blk, local_map, qual_map, &mut sh1);
            let mut sh2 = shadowed.clone();
            rewrite_block(else_blk, local_map, qual_map, &mut sh2);
        }
        Expr::TierRpc { body, .. } => {
            let mut sh = shadowed.clone();
            rewrite_block(body, local_map, qual_map, &mut sh);
        }
        Expr::Handle {
            body, effect, arms, ..
        } => {
            *effect = resolve_plain_name(effect, local_map, qual_map, &empty);
            rewrite_expr(body, local_map, qual_map, shadowed);
            for arm in arms {
                let mut arm_sh = shadowed.clone();
                for p in &arm.params {
                    arm_sh.insert(p.clone());
                }
                rewrite_expr(&mut arm.body, local_map, qual_map, &arm_sh);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut sh = shadowed.clone();
            for p in params {
                sh.insert(p.clone());
            }
            rewrite_expr(body, local_map, qual_map, &sh);
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    rewrite_expr(ex, local_map, qual_map, shadowed);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                rewrite_expr(el, local_map, qual_map, shadowed);
            }
        }
        _ => {}
    }
}
