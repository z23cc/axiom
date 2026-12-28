//! Insert reverse-order cleanup for native handles, user-defined `Drop` implementations,
//! nested owned struct fields (via synthesized `__ax_drop_glue_<Struct>`), and
//! conditionally-moved owners (via per-owner boolean drop flags `__ax_live_<var>_<id>`).

use crate::ast::*;
use crate::verify::check::{parse_channel_elem_ty, parse_map_kv_tys};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnedKind {
    Vec,
    Map,
    StrMap,
    Channel,
    Tensor,
    Custom(usize),
}

fn kind_from_type_name(n: &str) -> Option<OwnedKind> {
    if n.starts_with("Vec<") && n.ends_with('>') {
        return Some(OwnedKind::Vec);
    }
    if n.starts_with("Channel<") && n.ends_with('>') {
        return Some(OwnedKind::Channel);
    }
    if n.starts_with("Map<str,") && n.ends_with('>') {
        return Some(OwnedKind::StrMap);
    }
    if n.starts_with("Map<") && n.ends_with('>') {
        return Some(OwnedKind::Map);
    }
    match n {
        "Vec" | "Vec<f64>" | "Vec<str>" => Some(OwnedKind::Vec),
        "Map" => Some(OwnedKind::Map),
        "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some(OwnedKind::StrMap),
        "Channel" => Some(OwnedKind::Channel),
        "Tensor" => Some(OwnedKind::Tensor),
        _ => None,
    }
}

fn peel_transparent(mut e: &Expr) -> &Expr {
    while let Expr::Sanitize { expr, .. }
    | Expr::Declassify { expr, .. }
    | Expr::Comptime { expr, .. } = e
    {
        e = expr;
    }
    e
}

fn resolve_alias_map<'a>(
    mut ty: &'a TypeExpr,
    aliases: &'a BTreeMap<String, TypeExpr>,
) -> &'a TypeExpr {
    for _ in 0..32 {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ty = inner,
            TypeExpr::Named(n) => {
                if let Some(target) = aliases.get(n) {
                    ty = target;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    ty
}

struct InterprocInfo {
    /// Struct names that need drop (either explicit `impl Drop` or nested owned fields).
    custom: Vec<String>,
    /// Target drop function name for each entry in `custom` (`S__drop` or `__ax_drop_glue_S`).
    drop_fn_names: Vec<String>,
    /// Struct name -> field names that take ownership of an owned value in `StructLit`.
    struct_owned_fields: BTreeMap<String, BTreeSet<String>>,
    /// Struct name -> field name -> field type.
    struct_fields: BTreeMap<String, BTreeMap<String, TypeExpr>>,
    type_aliases: BTreeMap<String, TypeExpr>,
    interpreter: bool,
    fn_ret_types: BTreeMap<String, TypeExpr>,
    impl_method_ret_types: BTreeMap<(String, String), TypeExpr>,
    fn_take_params: BTreeMap<String, Vec<bool>>,
    /// `(type_name, method_name)` -> `take` flags for arguments AFTER optional `self`.
    impl_method_take_params: BTreeMap<(String, String), Vec<bool>>,
    static_methods: BTreeSet<(String, String)>,
    fn_names: BTreeSet<String>,
    table_names: BTreeSet<String>,
    soa_ret_fns: BTreeSet<String>,
}

impl InterprocInfo {
    fn resolve_ty<'a>(&'a self, ty: &'a TypeExpr) -> &'a TypeExpr {
        resolve_alias_map(ty, &self.type_aliases)
    }

    fn custom_kind(&self, name: &str) -> Option<OwnedKind> {
        self.custom
            .iter()
            .position(|n| n == name)
            .map(OwnedKind::Custom)
    }

    fn kind_from_type(&self, ty: &TypeExpr) -> Option<OwnedKind> {
        match self.resolve_ty(ty) {
            TypeExpr::Named(n) => kind_from_type_name(n).or_else(|| self.custom_kind(n)),
            _ => None,
        }
    }

    fn owns(&self, kind: OwnedKind) -> bool {
        !self.interpreter || matches!(kind, OwnedKind::Custom(_))
    }

    fn method_take_params(
        &self,
        receiver: &str,
        method: &str,
        var_types: &BTreeMap<String, TypeExpr>,
    ) -> Option<&Vec<bool>> {
        if let Some(rty) = var_types.get(receiver) {
            if let TypeExpr::Named(tn) | TypeExpr::Typestate(tn, _) = self.resolve_ty(rty) {
                if let Some(v) = self
                    .impl_method_take_params
                    .get(&(tn.clone(), method.to_string()))
                {
                    return Some(v);
                }
            }
        }
        self.impl_method_take_params
            .get(&(receiver.to_string(), method.to_string()))
    }
}

fn infer_expr_type(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_types: &BTreeMap<String, TypeExpr>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<TypeExpr> {
    match peel_transparent(val) {
        Expr::Var(vn, _) => var_types.get(vn).cloned(),
        Expr::StructLit { name, .. } => Some(TypeExpr::Named(name.clone())),
        Expr::VariantLit { typestate, .. } => Some(TypeExpr::Named(typestate.clone())),
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            if let Some(th) = ty_hint {
                return Some(th.clone());
            }
            for blk in [then_blk, else_blk] {
                let mut local_tys = var_types.clone();
                let mut local_soa = soa_ret_vars.clone();
                for st in &blk.stmts {
                    if let Stmt::Let {
                        name, ty, value, ..
                    } = st
                    {
                        if let Expr::Call { callee, .. } = value {
                            if ip.soa_ret_fns.contains(callee) {
                                local_soa.insert(name.clone());
                            }
                        }
                        if let Some(t) = ty
                            .clone()
                            .or_else(|| infer_expr_type(value, None, &local_tys, &local_soa, ip))
                        {
                            local_tys.insert(name.clone(), t);
                        } else {
                            local_tys.remove(name);
                        }
                    }
                }
                if let Some(tail) = blk.tail.as_deref() {
                    if let Some(t) = infer_expr_type(tail, None, &local_tys, &local_soa, ip) {
                        return Some(t);
                    }
                }
            }
            None
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            if let Some(th) = ty_hint {
                return Some(th.clone());
            }
            let sty = infer_expr_type(scrutinee, None, var_types, soa_ret_vars, ip);
            for arm in arms {
                let mut arm_tys = var_types.clone();
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        if let Some(ref st) = sty {
                            arm_tys.insert(b.clone(), st.clone());
                        } else {
                            arm_tys.remove(b);
                        }
                    }
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind: Some(b),
                    } => {
                        arm_tys.insert(
                            b.clone(),
                            TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        );
                    }
                    _ => {}
                }
                if let Some(t) = infer_expr_type(&arm.body, None, &arm_tys, soa_ret_vars, ip) {
                    return Some(t);
                }
            }
            None
        }
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if method == "new"
                && (receiver.starts_with("Channel<")
                    || receiver.starts_with("Map<")
                    || receiver.starts_with("Vec<"))
            {
                return Some(TypeExpr::Named(receiver.clone()));
            }
            match (receiver.as_str(), method.as_str()) {
                ("Vec", "new") => return Some(TypeExpr::Named("Vec".into())),
                ("Vec", "new_f64") => return Some(TypeExpr::Named("Vec<f64>".into())),
                ("Vec", "new_str") => return Some(TypeExpr::Named("Vec<str>".into())),
                ("Map", "new") => {
                    if let Some(TypeExpr::Named(n)) = ty_hint {
                        if n.starts_with("Map<") || n == "StrMap" {
                            return Some(TypeExpr::Named(n.clone()));
                        }
                    }
                    return Some(TypeExpr::Named("Map".into()));
                }
                ("Map", "new_str") | ("StrMap", "new") => {
                    return Some(TypeExpr::Named("StrMap".into()));
                }
                ("Channel", "new") => {
                    if let Some(TypeExpr::Named(n)) = ty_hint {
                        if n.starts_with("Channel<") {
                            return Some(TypeExpr::Named(n.clone()));
                        }
                    }
                    return Some(TypeExpr::Named("Channel".into()));
                }
                ("Tensor", "zeros" | "fill" | "arange" | "load_gguf") => {
                    return Some(TypeExpr::Named("Tensor".into()));
                }
                _ => {}
            }
            if let Some(rty) = var_types.get(receiver) {
                if let TypeExpr::Named(rn) | TypeExpr::Typestate(rn, _) = ip.resolve_ty(rty) {
                    if method == "recv" {
                        if let Some(et) = parse_channel_elem_ty(rn) {
                            return Some(et);
                        }
                        if let Some(th) = ty_hint {
                            return Some(th.clone());
                        }
                    }
                    if method == "get" {
                        if let Some((_, vt)) = parse_map_kv_tys(rn) {
                            return Some(vt);
                        }
                        if let Some(inner) =
                            rn.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>'))
                        {
                            return Some(TypeExpr::Named(inner.trim().to_string()));
                        }
                    }
                    if rn == "Tensor"
                        && matches!(
                            method.as_str(),
                            "add"
                                | "matmul"
                                | "gelu"
                                | "softmax"
                                | "rmsnorm"
                                | "backward_mse"
                                | "linear_backward_w"
                                | "quantize_q4"
                                | "matmul_q4"
                                | "transpose"
                                | "silu"
                                | "rope"
                        )
                    {
                        return Some(TypeExpr::Named("Tensor".into()));
                    }
                    if let Some(rt) = ip.impl_method_ret_types.get(&(rn.clone(), method.clone())) {
                        return Some(rt.clone());
                    }
                }
            }
            if let Some(rt) = ip
                .impl_method_ret_types
                .get(&(receiver.clone(), method.clone()))
            {
                return Some(rt.clone());
            }
            None
        }
        Expr::Call { callee, .. } => {
            if callee.starts_with("__ax_vec_map_") || callee.starts_with("__ax_vec_filter_") {
                return Some(TypeExpr::Named("Vec".into()));
            }
            ip.fn_ret_types.get(callee).cloned()
        }
        Expr::FieldAccess { expr, field, .. } => {
            if let Expr::Var(base, _) = peel_transparent(expr) {
                if soa_ret_vars.contains(base) {
                    if let Some(th) = ty_hint {
                        return Some(th.clone());
                    }
                }
            }
            let base_ty = infer_expr_type(expr, None, var_types, soa_ret_vars, ip)?;
            if let TypeExpr::Named(sn) = ip.resolve_ty(&base_ty) {
                if let Some(fty) = ip.struct_fields.get(sn).and_then(|fs| fs.get(field)) {
                    return Some(fty.clone());
                }
            }
            None
        }
        _ => None,
    }
}

fn is_container_kind(kind: OwnedKind) -> bool {
    matches!(kind, OwnedKind::Vec | OwnedKind::Map | OwnedKind::StrMap)
}

fn receiver_is_container(
    receiver: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    var_types
        .get(receiver)
        .and_then(|ty| ip.kind_from_type(ty))
        .is_some_and(is_container_kind)
}

fn is_container_store_arg(
    receiver: &str,
    method: &str,
    arg_idx: usize,
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    if !receiver_is_container(receiver, var_types, ip) {
        return false;
    }
    match method {
        "push" => arg_idx == 0,
        "set" | "set_unchecked" => arg_idx == 1,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provenance {
    /// Definitely a freshly constructed / transferred owner that must be dropped.
    Owned,
    /// Definitely borrowed (container `.get`, `__soa_read_*`, read param, or non-SoA field read).
    Borrowed,
    /// Branch expression (`if`/`match`) mixing owned and borrowed arms; needs a dynamic drop flag.
    Mixed,
}

fn combine_provenance(acc: Option<Provenance>, next: Provenance) -> Option<Provenance> {
    match (acc, next) {
        (None, p) => Some(p),
        (Some(Provenance::Mixed), _) | (_, Provenance::Mixed) => Some(Provenance::Mixed),
        (Some(a), b) if a == b => Some(a),
        _ => Some(Provenance::Mixed),
    }
}

fn is_inline_wrapper_if(cond: &Expr, else_blk: &Block) -> bool {
    matches!(cond, Expr::BoolLit(true, _)) && else_blk.stmts.is_empty() && else_blk.tail.is_none()
}

fn is_soa_read_binding(name: &str) -> bool {
    name.starts_with("__soa_read_") || name.contains("__soa_read_")
}

fn block_tail_provenance(
    blk: &Block,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<Provenance> {
    if block_always_terminates(blk) {
        return None;
    }
    let tail = blk.tail.as_deref()?;
    let mut local_tys = var_types.clone();
    let mut local_borrowed = borrowed_vars.clone();
    let mut local_mixed: BTreeSet<String> = BTreeSet::new();
    let mut local_soa = soa_ret_vars.clone();
    for st in &blk.stmts {
        if let Stmt::Let {
            name, ty, value, ..
        } = st
        {
            if let Expr::Call { callee, .. } = value {
                if ip.soa_ret_fns.contains(callee) {
                    local_soa.insert(name.clone());
                }
            }
            if let Some(t) = ty
                .clone()
                .or_else(|| infer_expr_type(value, None, &local_tys, &local_soa, ip))
            {
                local_tys.insert(name.clone(), t);
            } else {
                local_tys.remove(name);
            }
            if is_soa_read_binding(name) {
                local_borrowed.insert(name.clone());
                local_mixed.remove(name);
            } else {
                match expr_provenance_inner(
                    value,
                    &local_tys,
                    &local_borrowed,
                    &local_mixed,
                    &local_soa,
                    ip,
                ) {
                    Provenance::Borrowed => {
                        local_borrowed.insert(name.clone());
                        local_mixed.remove(name);
                    }
                    Provenance::Mixed => {
                        local_borrowed.remove(name);
                        local_mixed.insert(name.clone());
                    }
                    Provenance::Owned => {
                        local_borrowed.remove(name);
                        local_mixed.remove(name);
                    }
                }
            }
        }
    }
    Some(expr_provenance_inner(
        tail,
        &local_tys,
        &local_borrowed,
        &local_mixed,
        &local_soa,
        ip,
    ))
}

fn expr_provenance_inner(
    val: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    mixed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Provenance {
    match peel_transparent(val) {
        Expr::Var(vn, _) => {
            if is_soa_read_binding(vn) || borrowed_vars.contains(vn) {
                Provenance::Borrowed
            } else if mixed_vars.contains(vn) {
                Provenance::Mixed
            } else {
                Provenance::Owned
            }
        }
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if matches!(method.as_str(), "get" | "get_unchecked")
                && receiver_is_container(receiver, var_types, ip)
            {
                Provenance::Borrowed
            } else {
                Provenance::Owned
            }
        }
        Expr::StructLit { .. } | Expr::Call { .. } => Provenance::Owned,
        Expr::FieldAccess { expr, .. } => {
            if matches!(peel_transparent(expr), Expr::Var(b, _) if soa_ret_vars.contains(b)) {
                Provenance::Owned
            } else {
                Provenance::Borrowed
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            if is_inline_wrapper_if(cond, else_blk) {
                return block_tail_provenance(then_blk, var_types, borrowed_vars, soa_ret_vars, ip)
                    .unwrap_or(Provenance::Borrowed);
            }
            let mut acc = None;
            if let Some(p) =
                block_tail_provenance(then_blk, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                acc = combine_provenance(acc, p);
            }
            if let Some(p) =
                block_tail_provenance(else_blk, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                acc = combine_provenance(acc, p);
            }
            acc.unwrap_or(Provenance::Borrowed)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let sty = infer_expr_type(scrutinee, None, var_types, soa_ret_vars, ip);
            let mut acc = None;
            for arm in arms {
                if expr_always_terminates(&arm.body) {
                    continue;
                }
                let mut arm_tys = var_types.clone();
                let mut arm_borrowed = borrowed_vars.clone();
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        if let Some(ref st) = sty {
                            arm_tys.insert(b.clone(), st.clone());
                            if ip.kind_from_type(st).is_some() {
                                arm_borrowed.insert(b.clone());
                            }
                        }
                    }
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind: Some(b),
                    } => {
                        arm_tys.insert(
                            b.clone(),
                            TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        );
                    }
                    _ => {}
                }
                let p = expr_provenance_inner(
                    &arm.body,
                    &arm_tys,
                    &arm_borrowed,
                    mixed_vars,
                    soa_ret_vars,
                    ip,
                );
                acc = combine_provenance(acc, p);
            }
            acc.unwrap_or(Provenance::Borrowed)
        }
        _ => Provenance::Borrowed,
    }
}

fn expr_provenance(
    val: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Provenance {
    expr_provenance_inner(
        val,
        var_types,
        borrowed_vars,
        &BTreeSet::new(),
        soa_ret_vars,
        ip,
    )
}

fn make_set_flag_stmt(flag_name: &str, span: Span) -> Stmt {
    Stmt::Assign {
        target: LValue::Var(flag_name.to_string(), span),
        op: AssignOp::Assign,
        value: Expr::BoolLit(true, span),
        span,
    }
}

/// For a `Provenance::Mixed` branch expression (`if`/`match`), instrument every non-diverging
/// arm that yields an `Owned` value to set `flag_name = true` right before yielding, leaving
/// borrowed arms (`false`) untouched so the enclosing scope only drops freshly owned results.
fn mark_owned_arms_set_flag_block(
    blk: &mut Block,
    flag_name: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) {
    if block_always_terminates(blk) {
        return;
    }
    let mut local_tys = var_types.clone();
    let mut local_borrowed = borrowed_vars.clone();
    let mut local_soa = soa_ret_vars.clone();
    for st in &blk.stmts {
        if let Stmt::Let {
            name, ty, value, ..
        } = st
        {
            if let Expr::Call { callee, .. } = value {
                if ip.soa_ret_fns.contains(callee) {
                    local_soa.insert(name.clone());
                }
            }
            if let Some(t) = ty
                .clone()
                .or_else(|| infer_expr_type(value, None, &local_tys, &local_soa, ip))
            {
                local_tys.insert(name.clone(), t);
            } else {
                local_tys.remove(name);
            }
            if is_soa_read_binding(name)
                || expr_provenance(value, &local_tys, &local_borrowed, &local_soa, ip)
                    == Provenance::Borrowed
            {
                local_borrowed.insert(name.clone());
            } else {
                local_borrowed.remove(name);
            }
        }
    }
    let Some(tail) = blk.tail.as_mut() else {
        return;
    };
    let tsp = tail.span();
    match expr_provenance(tail, &local_tys, &local_borrowed, &local_soa, ip) {
        Provenance::Owned => {
            blk.stmts.push(make_set_flag_stmt(flag_name, tsp));
        }
        Provenance::Mixed => {
            mark_owned_arms_set_flag_expr(
                tail,
                flag_name,
                &local_tys,
                &local_borrowed,
                &local_soa,
                ip,
            );
        }
        Provenance::Borrowed => {}
    }
}

fn mark_owned_arms_set_flag_expr(
    e: &mut Expr,
    flag_name: &str,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) {
    match e {
        Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. } => mark_owned_arms_set_flag_expr(
            expr,
            flag_name,
            var_types,
            borrowed_vars,
            soa_ret_vars,
            ip,
        ),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            if is_inline_wrapper_if(cond, else_blk) {
                mark_owned_arms_set_flag_block(
                    then_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
            } else {
                mark_owned_arms_set_flag_block(
                    then_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
                mark_owned_arms_set_flag_block(
                    else_blk,
                    flag_name,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    ip,
                );
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let sty = infer_expr_type(scrutinee, None, var_types, soa_ret_vars, ip);
            for arm in arms {
                if expr_always_terminates(&arm.body) {
                    continue;
                }
                let mut arm_tys = var_types.clone();
                let mut arm_borrowed = borrowed_vars.clone();
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        if let Some(ref st) = sty {
                            arm_tys.insert(b.clone(), st.clone());
                            if ip.kind_from_type(st).is_some() {
                                arm_borrowed.insert(b.clone());
                            }
                        }
                    }
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind: Some(b),
                    } => {
                        arm_tys.insert(
                            b.clone(),
                            TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        );
                    }
                    _ => {}
                }
                let asp = arm.body.span();
                match expr_provenance(&arm.body, &arm_tys, &arm_borrowed, soa_ret_vars, ip) {
                    Provenance::Owned => {
                        let orig = std::mem::replace(&mut arm.body, Expr::UnitLit(asp));
                        arm.body = Expr::IfExpr {
                            cond: Box::new(Expr::BoolLit(true, asp)),
                            then_blk: Block {
                                stmts: vec![make_set_flag_stmt(flag_name, asp)],
                                tail: Some(Box::new(orig)),
                                span: asp,
                            },
                            else_blk: Block {
                                stmts: Vec::new(),
                                tail: None,
                                span: asp,
                            },
                            span: asp,
                        };
                    }
                    Provenance::Mixed => {
                        mark_owned_arms_set_flag_expr(
                            &mut arm.body,
                            flag_name,
                            &arm_tys,
                            &arm_borrowed,
                            soa_ret_vars,
                            ip,
                        );
                    }
                    Provenance::Borrowed => {}
                }
            }
        }
        _ => {}
    }
}

fn infer_owned_ctor(
    val: &Expr,
    ty_hint: Option<&TypeExpr>,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> Option<(TypeExpr, OwnedKind, Provenance)> {
    // A bare variable reference is never a fresh owner constructor (aliasing/borrowing is checked
    // separately at the statement/branch level).
    if matches!(peel_transparent(val), Expr::Var(_, _)) {
        return None;
    }
    let prov = expr_provenance(val, var_types, borrowed_vars, soa_ret_vars, ip);
    if prov == Provenance::Borrowed {
        return None;
    }
    let ty =
        infer_expr_type(val, ty_hint, var_types, soa_ret_vars, ip).or_else(|| ty_hint.cloned())?;
    let kind = ip.kind_from_type(&ty)?;
    Some((ty, kind, prov))
}

/// Insert deterministic `<var>.__drop()` / drop-glue calls across all functions in `m`,
/// tracking interprocedural `take` ownership moves, nested struct ownership, and conditional moves.
/// Returns `(auto_drops_inserted, ownership_moves_tracked)`.
pub fn insert_deterministic_drops(m: &mut Module) -> (usize, usize) {
    lower_drops(m, false)
}

pub(crate) fn lower_drops(m: &mut Module, interpreter: bool) -> (usize, usize) {
    let mut structs: BTreeMap<String, StructDef> = BTreeMap::new();
    let mut struct_fields: BTreeMap<String, BTreeMap<String, TypeExpr>> = BTreeMap::new();
    let mut type_aliases: BTreeMap<String, TypeExpr> = BTreeMap::new();
    let mut explicit_drop_uses: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut existing_fns: BTreeSet<String> = BTreeSet::new();
    let mut table_names: BTreeSet<String> = BTreeSet::new();

    for item in &m.items {
        match item {
            Item::Struct(sd) if sd.type_params.is_empty() && !sd.name.starts_with("__SoaVec_") => {
                structs.insert(sd.name.clone(), sd.clone());
                struct_fields.insert(
                    sd.name.clone(),
                    sd.fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
                );
            }
            Item::Table(t) => {
                table_names.insert(t.name.clone());
            }
            Item::TypeAlias(td) => {
                type_aliases.insert(td.name.clone(), td.base_ty.clone());
            }
            Item::Impl(im) if im.trait_name == "Drop" && im.type_params.is_empty() => {
                let uses = im
                    .methods
                    .first()
                    .map(|mf| mf.uses.clone())
                    .unwrap_or_default();
                explicit_drop_uses.insert(im.target_ty.clone(), uses);
            }
            Item::Fn(f) => {
                existing_fns.insert(f.name.clone());
            }
            _ => {}
        }
    }

    let owns_kind = |k: OwnedKind| !interpreter || matches!(k, OwnedKind::Custom(_));

    // Fixed-point discovery of all structs needing drop (explicit `impl Drop` OR nested owned fields).
    let mut needs_drop_set: BTreeSet<String> = explicit_drop_uses.keys().cloned().collect();
    for _ in 0..=structs.len() {
        let mut changed = false;
        for (sname, sdef) in &structs {
            if needs_drop_set.contains(sname) {
                continue;
            }
            let has_owned_field =
                sdef.fields
                    .iter()
                    .any(|fd| match resolve_alias_map(&fd.ty, &type_aliases) {
                        TypeExpr::Named(fnm) => {
                            needs_drop_set.contains(fnm)
                                || kind_from_type_name(fnm).is_some_and(owns_kind)
                        }
                        _ => false,
                    });
            if has_owned_field {
                needs_drop_set.insert(sname.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let custom: Vec<String> = needs_drop_set.iter().cloned().collect();
    let custom_idx = |name: &str| custom.iter().position(|n| n == name);

    // Map each struct in `custom` to its owned fields and drop function name.
    let mut drop_fn_names: Vec<String> = Vec::with_capacity(custom.len());
    let mut struct_owned_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut struct_drop_field_list: BTreeMap<String, Vec<(String, TypeExpr, OwnedKind)>> =
        BTreeMap::new();

    for sname in &custom {
        let mut owned_flds = Vec::new();
        let mut owned_names = BTreeSet::new();
        if let Some(sdef) = structs.get(sname) {
            for fd in &sdef.fields {
                let resolved = resolve_alias_map(&fd.ty, &type_aliases);
                let kind = match resolved {
                    TypeExpr::Named(fnm) => {
                        kind_from_type_name(fnm).or_else(|| custom_idx(fnm).map(OwnedKind::Custom))
                    }
                    _ => None,
                };
                if let Some(k) = kind {
                    if owns_kind(k) {
                        owned_names.insert(fd.name.clone());
                        owned_flds.push((fd.name.clone(), resolved.clone(), k));
                    }
                }
            }
        }
        let fn_name = if owned_flds.is_empty() {
            format!("{sname}__drop")
        } else {
            format!("__ax_drop_glue_{sname}")
        };
        drop_fn_names.push(fn_name);
        if !owned_names.is_empty() {
            struct_owned_fields.insert(sname.clone(), owned_names);
            struct_drop_field_list.insert(sname.clone(), owned_flds);
        }
    }

    // Collect transitive effects for synthesized drop glue functions.
    let mut glue_uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for sname in &custom {
        let mut effs = BTreeSet::new();
        if let Some(u) = explicit_drop_uses.get(sname) {
            effs.extend(u.iter().cloned());
        }
        glue_uses.insert(sname.clone(), effs);
    }
    for _ in 0..=custom.len() {
        let mut changed = false;
        for (sname, flds) in &struct_drop_field_list {
            let mut additions = Vec::new();
            for (_, _, fk) in flds {
                if let OwnedKind::Custom(idx) = fk {
                    if let Some(sub) = glue_uses.get(&custom[*idx]) {
                        additions.extend(sub.iter().cloned());
                    }
                }
            }
            let entry = glue_uses.entry(sname.clone()).or_default();
            for e in additions {
                if entry.insert(e) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Synthesize `__ax_drop_glue_<S>(self: S)` functions for structs with owned fields.
    let mut synthesized_glues: Vec<Item> = Vec::new();
    for (idx, sname) in custom.iter().enumerate() {
        let Some(owned_flds) = struct_drop_field_list.get(sname) else {
            continue;
        };
        let glue_name = &drop_fn_names[idx];
        if existing_fns.contains(glue_name) {
            continue;
        }
        let sp = structs.get(sname).map(|s| s.span).unwrap_or_default();
        let mut stmts = Vec::new();
        // Run the struct's own `impl Drop` first (matches Rust drop order), then drop owned fields.
        if explicit_drop_uses.contains_key(sname) {
            stmts.push(Stmt::ExprStmt {
                expr: Expr::Call {
                    callee: format!("{sname}__drop"),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var("self".into(), sp),
                        span: sp,
                    }],
                    span: sp,
                },
                span: sp,
            });
        }
        for (fi, (fname, fty, fkind)) in owned_flds.iter().enumerate() {
            let tmp = format!("__ax_df_{fi}_{fname}");
            stmts.push(Stmt::Let {
                mutable: false,
                name: tmp.clone(),
                ty: Some(fty.clone()),
                value: Expr::FieldAccess {
                    expr: Box::new(Expr::Var("self".into(), sp)),
                    field: fname.clone(),
                    span: sp,
                },
                span: sp,
            });
            let drop_stmt = match fkind {
                OwnedKind::Custom(cidx) => Stmt::ExprStmt {
                    expr: Expr::Call {
                        callee: drop_fn_names[*cidx].clone(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var(tmp, sp),
                            span: sp,
                        }],
                        span: sp,
                    },
                    span: sp,
                },
                _ => Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: tmp,
                        method: "__drop".into(),
                        args: Vec::new(),
                        span: sp,
                    },
                    span: sp,
                },
            };
            stmts.push(drop_stmt);
        }
        let uses: Vec<String> = glue_uses
            .get(sname)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        synthesized_glues.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            is_priv: false,
            origin_module: None,
            name: glue_name.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params: vec![Param {
                mode: ParamMode::Read,
                name: "self".into(),
                ty: TypeExpr::Named(sname.clone()),
                span: sp,
            }],
            ret_ty: TypeExpr::Unit,
            uses,
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts,
                tail: None,
                span: sp,
            },
            span: sp,
        }));
    }

    let mut fn_ret_types = BTreeMap::new();
    let mut impl_method_ret_types = BTreeMap::new();
    let mut fn_take_params = BTreeMap::new();
    let mut impl_method_take_params = BTreeMap::new();
    let mut static_methods = BTreeSet::new();
    let mut soa_ret_fns = BTreeSet::new();

    for item in &m.items {
        if let Item::Impl(im) = item {
            if im.type_params.is_empty() {
                for mf in &im.methods {
                    impl_method_ret_types
                        .insert((im.target_ty.clone(), mf.name.clone()), mf.ret_ty.clone());
                    let has_self = mf.params.first().is_some_and(|p| p.name == "self");
                    if !has_self {
                        static_methods.insert((im.target_ty.clone(), mf.name.clone()));
                    }
                    let arg_params = if has_self {
                        &mf.params[1..]
                    } else {
                        &mf.params[..]
                    };
                    let takes: Vec<bool> = arg_params
                        .iter()
                        .map(|p| p.mode == ParamMode::Take)
                        .collect();
                    if takes.iter().any(|&t| t) {
                        impl_method_take_params
                            .insert((im.target_ty.clone(), mf.name.clone()), takes);
                    }
                }
            }
        }
        if let Item::Fn(f) = item {
            fn_ret_types.insert(f.name.clone(), f.ret_ty.clone());
            if let TypeExpr::Named(n) = &f.ret_ty {
                if n.starts_with("__SoaVec_") {
                    soa_ret_fns.insert(f.name.clone());
                }
            }
            let takes: Vec<bool> = f.params.iter().map(|p| p.mode == ParamMode::Take).collect();
            if takes.iter().any(|&t| t) {
                fn_take_params.insert(f.name.clone(), takes);
            }
        }
    }

    let ip = InterprocInfo {
        custom,
        drop_fn_names,
        struct_owned_fields,
        struct_fields,
        type_aliases,
        interpreter,
        fn_ret_types,
        impl_method_ret_types,
        fn_take_params,
        impl_method_take_params,
        static_methods,
        fn_names: existing_fns,
        table_names,
        soa_ret_fns,
    };

    let mut inserted = 0usize;
    let mut moves_tracked = 0usize;
    let mut counter = 0usize;

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() && !f.name.starts_with("__ax_drop_glue_") => {
                run_drop_pass_on_fn(f, &ip, &mut counter, &mut inserted, &mut moves_tracked);
            }
            Item::Test(t) => {
                let mut used = BTreeSet::new();
                alpha_rename_block(&mut t.body, &mut used, &BTreeMap::new(), &ip, &mut counter);
                desugar_short_circuit_block(&mut t.body, &ip);
                process_block(
                    &mut t.body,
                    false,
                    false,
                    &ip,
                    &mut BTreeMap::new(),
                    &mut BTreeMap::new(),
                    &mut BTreeSet::new(),
                    &mut BTreeSet::new(),
                    vec![],
                    &[],
                    &BTreeMap::new(),
                    &mut counter,
                    &mut inserted,
                    &mut moves_tracked,
                );
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    run_drop_pass_on_fn(mf, &ip, &mut counter, &mut inserted, &mut moves_tracked);
                }
            }
            _ => {}
        }
    }

    m.items.extend(synthesized_glues);
    (inserted, moves_tracked)
}

fn run_drop_pass_on_fn(
    f: &mut FnDef,
    ip: &InterprocInfo,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    if ip
        .kind_from_type(&f.ret_ty)
        .is_some_and(|k| matches!(k, OwnedKind::Custom(_)))
    {
        f.body.split_owner_returns(true);
    }
    let mut used: BTreeSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    alpha_rename_block(&mut f.body, &mut used, &BTreeMap::new(), ip, counter);
    desugar_short_circuit_block(&mut f.body, ip);

    let mut var_kinds = BTreeMap::new();
    let mut var_types = BTreeMap::new();
    let mut borrowed_vars = BTreeSet::new();
    let mut initial_owned: Vec<(String, Span)> = Vec::new();
    for p in &f.params {
        var_types.insert(p.name.clone(), p.ty.clone());
        if let Some(k) = ip.kind_from_type(&p.ty) {
            var_kinds.insert(p.name.clone(), k);
            // `take` parameters transfer ownership into this function: callee MUST auto-drop them
            // unless callee moves them onward via `take`, struct packing, or return!
            if p.mode == ParamMode::Take && ip.owns(k) {
                initial_owned.push((p.name.clone(), p.span));
            } else if p.mode != ParamMode::Take {
                borrowed_vars.insert(p.name.clone());
            }
        }
    }
    let outer_live: Vec<(String, Span)> = Vec::new();
    let mut soa_ret_vars = BTreeSet::new();
    process_block(
        &mut f.body,
        false,
        false,
        ip,
        &mut var_kinds,
        &mut var_types,
        &mut borrowed_vars,
        &mut soa_ret_vars,
        initial_owned,
        &outer_live,
        &BTreeMap::new(),
        counter,
        inserted,
        moves_tracked,
    );
}

// ============================================================================
// PRE-PASS 1: Alpha-rename shadowed bindings so every local has a unique name.
// ============================================================================

fn alpha_rename_block(
    blk: &mut Block,
    used: &mut BTreeSet<String>,
    outer_rename: &BTreeMap<String, String>,
    ip: &InterprocInfo,
    counter: &mut usize,
) {
    let mut rename = outer_rename.clone();
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                alpha_rename_expr(value, used, &rename, ip, counter);
                if !used.insert(name.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, name);
                    used.insert(fresh.clone());
                    rename.insert(name.clone(), fresh.clone());
                    *name = fresh;
                }
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(n, _) => {
                        if let Some(r) = rename.get(n) {
                            *n = r.clone();
                        }
                    }
                    LValue::Field { base, .. } => {
                        if let Some(r) = rename.get(base) {
                            *base = r.clone();
                        }
                    }
                    LValue::TableField { key, .. } => {
                        alpha_rename_expr(key, used, &rename, ip, counter);
                    }
                    LValue::Index { base, index, .. } => {
                        if let Some(r) = rename.get(base) {
                            *base = r.clone();
                        }
                        alpha_rename_expr(index, used, &rename, ip, counter);
                    }
                }
                alpha_rename_expr(value, used, &rename, ip, counter);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            }
            | Stmt::ExprStmt { expr: v, .. } => {
                alpha_rename_expr(v, used, &rename, ip, counter);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                alpha_rename_expr(cond, used, &rename, ip, counter);
                alpha_rename_block(then_blk, used, &rename, ip, counter);
                if let Some(eb) = else_blk {
                    alpha_rename_block(eb, used, &rename, ip, counter);
                }
            }
            Stmt::While { cond, body, .. } => {
                alpha_rename_expr(cond, used, &rename, ip, counter);
                alpha_rename_block(body, used, &rename, ip, counter);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                alpha_rename_expr(iter, used, &rename, ip, counter);
                let mut inner = rename.clone();
                if !used.insert(var.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, var);
                    used.insert(fresh.clone());
                    inner.insert(var.clone(), fresh.clone());
                    *var = fresh;
                }
                alpha_rename_block(body, used, &inner, ip, counter);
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
                alpha_rename_expr(start, used, &rename, ip, counter);
                alpha_rename_expr(end, used, &rename, ip, counter);
                let mut inner = rename.clone();
                if !used.insert(var.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, var);
                    used.insert(fresh.clone());
                    inner.insert(var.clone(), fresh.clone());
                    *var = fresh;
                }
                alpha_rename_block(body, used, &inner, ip, counter);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                alpha_rename_block(body, used, &rename, ip, counter);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        alpha_rename_expr(t, used, &rename, ip, counter);
    }
}

fn alpha_rename_expr(
    e: &mut Expr,
    used: &mut BTreeSet<String>,
    rename: &BTreeMap<String, String>,
    ip: &InterprocInfo,
    counter: &mut usize,
) {
    match e {
        Expr::Var(n, _) => {
            if let Some(r) = rename.get(n) {
                *n = r.clone();
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if !ip
                .static_methods
                .contains(&(receiver.clone(), method.clone()))
            {
                if let Some(r) = rename.get(receiver) {
                    *receiver = r.clone();
                }
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, used, rename, ip, counter);
            }
        }
        Expr::Call { callee, args, .. } => {
            if !ip.fn_names.contains(callee) {
                if let Some(r) = rename.get(callee) {
                    *callee = r.clone();
                }
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, used, rename, ip, counter);
            }
        }
        Expr::TableIndex { table, key, .. } => {
            if !ip.table_names.contains(table) {
                if let Some(r) = rename.get(table) {
                    *table = r.clone();
                }
            }
            alpha_rename_expr(key, used, rename, ip, counter);
        }
        Expr::Binary { lhs, rhs, .. } => {
            alpha_rename_expr(lhs, used, rename, ip, counter);
            alpha_rename_expr(rhs, used, rename, ip, counter);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Old(x, _)
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => alpha_rename_expr(x, used, rename, ip, counter),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                alpha_rename_expr(v, used, rename, ip, counter);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                alpha_rename_expr(el, used, rename, ip, counter);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    alpha_rename_expr(ex, used, rename, ip, counter);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            alpha_rename_expr(cond, used, rename, ip, counter);
            alpha_rename_block(then_blk, used, rename, ip, counter);
            alpha_rename_block(else_blk, used, rename, ip, counter);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            alpha_rename_expr(scrutinee, used, rename, ip, counter);
            for arm in arms {
                let mut arm_rename = rename.clone();
                match &mut arm.pattern {
                    Pattern::Bind(b) => {
                        if !used.insert(b.clone()) {
                            *counter += 1;
                            let fresh = format!("__ax_sh_{}_{}", *counter, b);
                            used.insert(fresh.clone());
                            arm_rename.insert(b.clone(), fresh.clone());
                            *b = fresh;
                        }
                    }
                    Pattern::Variant { bind: Some(b), .. } => {
                        if !used.insert(b.clone()) {
                            *counter += 1;
                            let fresh = format!("__ax_sh_{}_{}", *counter, b);
                            used.insert(fresh.clone());
                            arm_rename.insert(b.clone(), fresh.clone());
                            *b = fresh;
                        }
                    }
                    _ => {}
                }
                if let Some(g) = &mut arm.guard {
                    alpha_rename_expr(g, used, &arm_rename, ip, counter);
                }
                alpha_rename_expr(&mut arm.body, used, &arm_rename, ip, counter);
            }
        }
        Expr::Handle { body, arms, .. } => {
            alpha_rename_expr(body, used, rename, ip, counter);
            for arm in arms {
                let mut arm_rename = rename.clone();
                for p in &mut arm.params {
                    if !used.insert(p.clone()) {
                        *counter += 1;
                        let fresh = format!("__ax_sh_{}_{}", *counter, p);
                        used.insert(fresh.clone());
                        arm_rename.insert(p.clone(), fresh.clone());
                        *p = fresh;
                    }
                }
                alpha_rename_expr(&mut arm.body, used, &arm_rename, ip, counter);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut c_rename = rename.clone();
            for p in params {
                if !used.insert(p.clone()) {
                    *counter += 1;
                    let fresh = format!("__ax_sh_{}_{}", *counter, p);
                    used.insert(fresh.clone());
                    c_rename.insert(p.clone(), fresh.clone());
                    *p = fresh;
                }
            }
            alpha_rename_expr(body, used, &c_rename, ip, counter);
        }
        Expr::TierRpc { body, .. } => alpha_rename_block(body, used, rename, ip, counter),
        _ => {}
    }
}

// ============================================================================
// PRE-PASS 2: Lower short-circuit `&&` / `||` whose RHS moves an owner into
// explicit `if` branches so drop flags only clear when the RHS actually runs.
// ============================================================================

fn expr_contains_ownership_move(e: &Expr, ip: &InterprocInfo) -> bool {
    let mut moved = BTreeSet::new();
    collect_moved_in_expr(e, ip, &BTreeMap::new(), &mut moved);
    if !moved.is_empty() {
        return true;
    }
    let mut cond_moved = BTreeSet::new();
    collect_cond_moved_in_expr(e, ip, &BTreeMap::new(), &mut cond_moved);
    !cond_moved.is_empty()
}

fn block_may_produce_owned_temp(blk: &Block, ip: &InterprocInfo) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
            expr_may_produce_owned_temp(value, ip)
        }
        Stmt::Assign { target, value, .. } => {
            let key_hit = match target {
                LValue::TableField { key, .. } | LValue::Index { index: key, .. } => {
                    expr_may_produce_owned_temp(key, ip)
                }
                LValue::Var(_, _) | LValue::Field { .. } => false,
            };
            key_hit || expr_may_produce_owned_temp(value, ip)
        }
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => value
            .as_ref()
            .is_some_and(|v| expr_may_produce_owned_temp(v, ip)),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_may_produce_owned_temp(cond, ip)
                || block_may_produce_owned_temp(then_blk, ip)
                || else_blk
                    .as_ref()
                    .is_some_and(|eb| block_may_produce_owned_temp(eb, ip))
        }
        Stmt::While { cond, body, .. }
        | Stmt::ForIn {
            iter: cond, body, ..
        } => expr_may_produce_owned_temp(cond, ip) || block_may_produce_owned_temp(body, ip),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            expr_may_produce_owned_temp(start, ip)
                || expr_may_produce_owned_temp(end, ip)
                || block_may_produce_owned_temp(body, ip)
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            block_may_produce_owned_temp(body, ip)
        }
    }) || blk
        .tail
        .as_deref()
        .is_some_and(|t| expr_may_produce_owned_temp(t, ip))
}

fn expr_may_produce_owned_temp(e: &Expr, ip: &InterprocInfo) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => false,
        Expr::StructLit { name, fields, .. } => {
            ip.custom_kind(name).is_some_and(|k| ip.owns(k))
                || fields
                    .iter()
                    .any(|(_, v)| expr_may_produce_owned_temp(v, ip))
        }
        Expr::VariantLit { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_may_produce_owned_temp(v, ip)),
        Expr::Call { callee, args, .. } => {
            if (!ip.interpreter
                && (callee.starts_with("__ax_vec_map_") || callee.starts_with("__ax_vec_filter_")))
                || ip
                    .fn_ret_types
                    .get(callee)
                    .and_then(|rt| ip.kind_from_type(rt))
                    .is_some_and(|k| ip.owns(k))
            {
                return true;
            }
            args.iter()
                .any(|a| expr_may_produce_owned_temp(&a.expr, ip))
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let static_owned = !ip.interpreter
                && ((method == "new"
                    && (matches!(receiver.as_str(), "Vec" | "Map" | "StrMap" | "Channel")
                        || receiver.starts_with("Vec<")
                        || receiver.starts_with("Map<")
                        || receiver.starts_with("Channel<")))
                    || matches!(
                        (receiver.as_str(), method.as_str()),
                        ("Vec", "new_f64" | "new_str")
                            | ("Map", "new_str")
                            | ("Tensor", "zeros" | "fill" | "arange" | "load_gguf")
                    )
                    || matches!(
                        method.as_str(),
                        "add"
                            | "matmul"
                            | "gelu"
                            | "softmax"
                            | "rmsnorm"
                            | "backward_mse"
                            | "linear_backward_w"
                            | "quantize_q4"
                            | "matmul_q4"
                            | "transpose"
                            | "silu"
                            | "rope"
                    ));
            if static_owned
                || method == "recv"
                || ip.impl_method_ret_types.iter().any(|((_, m), rt)| {
                    m == method && ip.kind_from_type(rt).is_some_and(|k| ip.owns(k))
                })
            {
                return true;
            }
            args.iter()
                .any(|a| expr_may_produce_owned_temp(&a.expr, ip))
        }
        Expr::Binary { lhs, rhs, .. } => {
            expr_may_produce_owned_temp(lhs, ip) || expr_may_produce_owned_temp(rhs, ip)
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::Old(x, _) => expr_may_produce_owned_temp(x, ip),
        Expr::VecLit { elems, .. } => elems.iter().any(|el| expr_may_produce_owned_temp(el, ip)),
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => expr_may_produce_owned_temp(ex, ip),
            FormatPart::Lit(_) => false,
        }),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_may_produce_owned_temp(cond, ip)
                || block_may_produce_owned_temp(then_blk, ip)
                || block_may_produce_owned_temp(else_blk, ip)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_may_produce_owned_temp(scrutinee, ip)
                || arms.iter().any(|arm| {
                    arm.guard
                        .as_ref()
                        .is_some_and(|g| expr_may_produce_owned_temp(g, ip))
                        || expr_may_produce_owned_temp(&arm.body, ip)
                })
        }
        Expr::Handle { body, arms, .. } => {
            expr_may_produce_owned_temp(body, ip)
                || arms
                    .iter()
                    .any(|arm| expr_may_produce_owned_temp(&arm.body, ip))
        }
        Expr::TierRpc { body, .. } => block_may_produce_owned_temp(body, ip),
    }
}

fn desugar_short_circuit_block(blk: &mut Block, ip: &InterprocInfo) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt { expr: value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Fail {
                message: Some(value),
                ..
            } => desugar_short_circuit_expr(value, ip),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    desugar_short_circuit_expr(key, ip);
                }
                desugar_short_circuit_expr(value, ip);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                desugar_short_circuit_expr(cond, ip);
                desugar_short_circuit_block(then_blk, ip);
                if let Some(eb) = else_blk {
                    desugar_short_circuit_block(eb, ip);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                desugar_short_circuit_expr(cond, ip);
                desugar_short_circuit_block(body, ip);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                desugar_short_circuit_expr(start, ip);
                desugar_short_circuit_expr(end, ip);
                desugar_short_circuit_block(body, ip);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                desugar_short_circuit_block(body, ip);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        desugar_short_circuit_expr(t, ip);
    }
}

fn desugar_short_circuit_expr(e: &mut Expr, ip: &InterprocInfo) {
    match e {
        Expr::Binary { op, lhs, rhs, span } => {
            desugar_short_circuit_expr(lhs, ip);
            desugar_short_circuit_expr(rhs, ip);
            if matches!(op, BinOp::And | BinOp::Or)
                && (expr_contains_ownership_move(rhs, ip) || expr_may_produce_owned_temp(rhs, ip))
            {
                let sp = *span;
                let cond = lhs.clone();
                let rhs_owned = rhs.clone();
                let (then_tail, else_tail) = if *op == BinOp::And {
                    (rhs_owned, Box::new(Expr::BoolLit(false, sp)))
                } else {
                    (Box::new(Expr::BoolLit(true, sp)), rhs_owned)
                };
                *e = Expr::IfExpr {
                    cond,
                    then_blk: Block {
                        stmts: Vec::new(),
                        tail: Some(then_tail),
                        span: sp,
                    },
                    else_blk: Block {
                        stmts: Vec::new(),
                        tail: Some(else_tail),
                        span: sp,
                    },
                    span: sp,
                };
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => desugar_short_circuit_expr(x, ip),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                desugar_short_circuit_expr(&mut a.expr, ip);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                desugar_short_circuit_expr(v, ip);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                desugar_short_circuit_expr(el, ip);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    desugar_short_circuit_expr(ex, ip);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            desugar_short_circuit_expr(cond, ip);
            desugar_short_circuit_block(then_blk, ip);
            desugar_short_circuit_block(else_blk, ip);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            desugar_short_circuit_expr(scrutinee, ip);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    desugar_short_circuit_expr(g, ip);
                }
                desugar_short_circuit_expr(&mut arm.body, ip);
            }
        }
        Expr::Handle { body, arms, .. } => {
            desugar_short_circuit_expr(body, ip);
            for arm in arms {
                desugar_short_circuit_expr(&mut arm.body, ip);
            }
        }
        Expr::TierRpc { body, .. } => desugar_short_circuit_block(body, ip),
        _ => {}
    }
}

/// Collect variables that are moved inside a non-terminating sub-branch (`if`, `if-expr`, `match`,
/// or loop body) so the enclosing scope can allocate a dynamic drop flag (`__ax_live_*`) for them.
fn collect_cond_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    in_branch: bool,
    is_value_branch: bool,
    out: &mut BTreeSet<String>,
) {
    let record_here = in_branch && !block_always_terminates(blk);
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if record_here {
                    if name.starts_with("__ax_cs_val_") {
                        if let Expr::Var(vn, _) = peel_transparent(value) {
                            out.insert(vn.clone());
                        }
                    }
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                if record_here {
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    if record_here {
                        collect_moved_in_expr(key, ip, var_types, out);
                    }
                    collect_cond_moved_in_expr(key, ip, var_types, out);
                }
                if record_here {
                    collect_moved_in_expr(value, ip, var_types, out);
                }
                collect_cond_moved_in_expr(value, ip, var_types, out);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_cond_moved_in_expr(v, ip, var_types, out);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if record_here {
                    collect_moved_in_expr(cond, ip, var_types, out);
                }
                collect_cond_moved_in_expr(cond, ip, var_types, out);
                collect_cond_moved_in_block(then_blk, ip, var_types, true, false, out);
                if let Some(eb) = else_blk {
                    collect_cond_moved_in_block(eb, ip, var_types, true, false, out);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                if record_here {
                    collect_moved_in_expr(cond, ip, var_types, out);
                }
                collect_cond_moved_in_expr(cond, ip, var_types, out);
                collect_cond_moved_in_block(body, ip, var_types, true, false, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                if record_here {
                    collect_moved_in_expr(start, ip, var_types, out);
                    collect_moved_in_expr(end, ip, var_types, out);
                }
                collect_cond_moved_in_expr(start, ip, var_types, out);
                collect_cond_moved_in_expr(end, ip, var_types, out);
                collect_cond_moved_in_block(body, ip, var_types, true, false, out);
            }
            Stmt::Spawn { body, .. } => {
                // Inside a branch, moving an owner into `spawn` makes the outer drop conditional.
                // At top level, `spawn` unconditionally transfers ownership to the worker thread,
                // which creates its own drop flag if the worker moves conditionally.
                if record_here {
                    collect_any_moved_in_block(body, ip, var_types, out);
                }
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                collect_cond_moved_in_block(body, ip, var_types, in_branch, false, out);
            }
        }
    }
    if let Some(t) = &blk.tail {
        if record_here {
            collect_moved_in_expr(t, ip, var_types, out);
            if is_value_branch {
                if let Expr::Var(vn, _) = peel_transparent(t) {
                    out.insert(vn.clone());
                }
            }
        }
        collect_cond_moved_in_expr(t, ip, var_types, out);
    }
}

fn collect_cond_moved_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    out: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => {}
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_cond_moved_in_expr(cond, ip, var_types, out);
            collect_cond_moved_in_block(then_blk, ip, var_types, true, true, out);
            collect_cond_moved_in_block(else_blk, ip, var_types, true, true, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_cond_moved_in_expr(scrutinee, ip, var_types, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_moved_in_expr(g, ip, var_types, out);
                    collect_cond_moved_in_expr(g, ip, var_types, out);
                }
                if let Expr::Var(vn, _) = peel_transparent(&arm.body) {
                    out.insert(vn.clone());
                }
                collect_moved_in_expr(&arm.body, ip, var_types, out);
                collect_cond_moved_in_expr(&arm.body, ip, var_types, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_cond_moved_in_expr(lhs, ip, var_types, out);
            collect_cond_moved_in_expr(rhs, ip, var_types, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_cond_moved_in_expr(x, ip, var_types, out),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                collect_cond_moved_in_expr(&a.expr, ip, var_types, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_cond_moved_in_expr(v, ip, var_types, out);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_cond_moved_in_expr(el, ip, var_types, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_cond_moved_in_expr(ex, ip, var_types, out);
                }
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_cond_moved_in_expr(body, ip, var_types, out);
            for arm in arms {
                collect_moved_in_expr(&arm.body, ip, var_types, out);
                collect_cond_moved_in_expr(&arm.body, ip, var_types, out);
            }
        }
        Expr::TierRpc { body, .. } => {
            collect_cond_moved_in_block(body, ip, var_types, false, false, out);
        }
    }
}

/// Collects variables that escape a block via raw aliasing, reassignment, variant packing,
/// or `parallel` blocks. Conditionally-moved owners are tracked via drop flags instead of escaping.
fn collect_escaped_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    top_level: bool,
    cond_moved: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    let top_level = top_level || block_always_terminates(blk);
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if let Expr::Var(v, _) = peel_transparent(value) {
                    if !name.starts_with("__ax_cs_val_") {
                        escaped.insert(v.clone());
                    }
                }
                collect_escaped_in_expr(value, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        escaped.insert(v.clone());
                    }
                    LValue::TableField { key, .. } | LValue::Index { index: key, .. } => {
                        collect_escaped_in_expr(
                            key, ip, var_types, !top_level, cond_moved, escaped,
                        );
                    }
                    LValue::Field { .. } => {}
                }
                if let Expr::Var(v, _) = peel_transparent(value) {
                    escaped.insert(v.clone());
                }
                collect_escaped_in_expr(value, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_escaped_in_expr(v, ip, var_types, false, cond_moved, escaped);
                }
            }
            Stmt::ExprStmt { expr, .. } => {
                collect_escaped_in_expr(expr, ip, var_types, !top_level, cond_moved, escaped);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(then_blk, ip, var_types, false, cond_moved, escaped);
                if let Some(eb) = else_blk {
                    collect_escaped_in_block(eb, ip, var_types, false, cond_moved, escaped);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_escaped_in_expr(start, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_expr(end, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_escaped_in_expr(iter, ip, var_types, true, cond_moved, escaped);
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
            Stmt::Parallel { body, .. } => {
                collect_all_vars_in_block(body, escaped);
            }
            Stmt::Spawn { .. } => {}
            Stmt::Arena { body, .. } => {
                collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
            }
        }
    }
    if let Some(t) = &blk.tail {
        if !top_level {
            if let Expr::Var(vn, _) = peel_transparent(t) {
                if !cond_moved.contains(vn) {
                    escaped.insert(vn.clone());
                }
            }
        }
        collect_escaped_in_expr(t, ip, var_types, !top_level, cond_moved, escaped);
    }
}

fn collect_escaped_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    in_conditional_subblock: bool,
    cond_moved: &BTreeSet<String>,
    escaped: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. } => {}
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if method == "__drop" {
                escaped.insert(receiver.clone());
            }
            let takes = ip.method_take_params(receiver, method, var_types);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take && in_conditional_subblock {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        if !cond_moved.contains(v) {
                            escaped.insert(v.clone());
                        }
                    }
                }
                collect_escaped_in_expr(
                    &a.expr,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                if let Some(CallArg { expr, .. }) = args.first() {
                    if let Expr::Var(n, _) = peel_transparent(expr) {
                        escaped.insert(n.clone());
                    }
                }
            }
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take && in_conditional_subblock {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        if !cond_moved.contains(v) {
                            escaped.insert(v.clone());
                        }
                    }
                }
                collect_escaped_in_expr(
                    &a.expr,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_escaped_in_expr(
                lhs,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
            collect_escaped_in_expr(
                rhs,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => {
            collect_escaped_in_expr(
                x,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_escaped_in_expr(cond, ip, var_types, true, cond_moved, escaped);
            collect_escaped_in_block(then_blk, ip, var_types, false, cond_moved, escaped);
            collect_escaped_in_block(else_blk, ip, var_types, false, cond_moved, escaped);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_escaped_in_expr(scrutinee, ip, var_types, true, cond_moved, escaped);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_escaped_in_expr(g, ip, var_types, true, cond_moved, escaped);
                }
                if let Expr::Var(v, _) = peel_transparent(&a.body) {
                    if !cond_moved.contains(v) {
                        escaped.insert(v.clone());
                    }
                }
                collect_escaped_in_expr(&a.body, ip, var_types, true, cond_moved, escaped);
            }
        }
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            for (fname, v) in fields {
                if let Expr::Var(vn, _) = peel_transparent(v) {
                    // Only escape if this struct field will NOT drop `vn` (e.g. non-owned packing).
                    if owned_fields.is_none_or(|of| !of.contains(fname)) {
                        escaped.insert(vn.clone());
                    }
                }
                collect_escaped_in_expr(
                    v,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                if let Expr::Var(vn, _) = peel_transparent(v) {
                    escaped.insert(vn.clone());
                }
                collect_escaped_in_expr(
                    v,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_escaped_in_expr(
                    el,
                    ip,
                    var_types,
                    in_conditional_subblock,
                    cond_moved,
                    escaped,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_escaped_in_expr(
                        ex,
                        ip,
                        var_types,
                        in_conditional_subblock,
                        cond_moved,
                        escaped,
                    );
                }
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_escaped_in_expr(
                body,
                ip,
                var_types,
                in_conditional_subblock,
                cond_moved,
                escaped,
            );
            for arm in arms {
                collect_escaped_in_expr(&arm.body, ip, var_types, true, cond_moved, escaped);
            }
        }
        Expr::Closure { body, .. } => {
            collect_all_vars_in_expr(body, escaped);
        }
        Expr::TierRpc { body, .. } => {
            collect_escaped_in_block(body, ip, var_types, false, cond_moved, escaped);
        }
    }
}

/// Collect variables unconditionally moved via `take v` or moved into owned struct fields
/// inside an expression (does NOT descend into conditional `IfExpr`/`Match` branches).
fn collect_moved_in_expr(
    e: &Expr,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. } => {}
        Expr::Call { callee, args, .. } => {
            let takes = ip.fn_take_params.get(callee);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, var_types, moved);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let takes = ip.method_take_params(receiver, method, var_types);
            for (idx, a) in args.iter().enumerate() {
                let is_take = a.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                if is_take {
                    if let Expr::Var(v, _) = peel_transparent(&a.expr) {
                        moved.insert(v.clone());
                    }
                }
                collect_moved_in_expr(&a.expr, ip, var_types, moved);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_moved_in_expr(lhs, ip, var_types, moved);
            collect_moved_in_expr(rhs, ip, var_types, moved);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_moved_in_expr(x, ip, var_types, moved),
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            for (fname, v) in fields {
                if owned_fields.is_some_and(|of| of.contains(fname)) {
                    if let Expr::Var(vn, _) = peel_transparent(v) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(v, ip, var_types, moved);
            }
        }
        Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_moved_in_expr(v, ip, var_types, moved);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_moved_in_expr(el, ip, var_types, moved);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_moved_in_expr(ex, ip, var_types, moved);
                }
            }
        }
        Expr::IfExpr { cond, .. } => {
            collect_moved_in_expr(cond, ip, var_types, moved);
        }
        Expr::Match { scrutinee, .. } => {
            collect_moved_in_expr(scrutinee, ip, var_types, moved);
        }
        Expr::Handle { body, .. } => {
            collect_moved_in_expr(body, ip, var_types, moved);
        }
        Expr::TierRpc { body, .. } => {
            collect_uncond_moved_in_block(body, ip, var_types, moved);
        }
    }
}

fn collect_all_vars_in_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                collect_all_vars_in_expr(value, out)
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        out.insert(v.clone());
                    }
                    LValue::Field { base, .. } => {
                        out.insert(base.clone());
                    }
                    LValue::TableField { key, .. } => collect_all_vars_in_expr(key, out),
                    LValue::Index { base, index, .. } => {
                        out.insert(base.clone());
                        collect_all_vars_in_expr(index, out);
                    }
                }
                collect_all_vars_in_expr(value, out);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_all_vars_in_expr(v, out);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_all_vars_in_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                collect_all_vars_in_expr(cond, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_all_vars_in_expr(start, out);
                collect_all_vars_in_expr(end, out);
                collect_all_vars_in_block(body, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_all_vars_in_block(body, out);
            }
        }
    }
    if let Some(t) = &blk.tail {
        collect_all_vars_in_expr(t, out);
    }
}

fn collect_all_vars_in_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Hole { .. } => {}
        Expr::Var(v, _) => {
            out.insert(v.clone());
        }
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_all_vars_in_expr(&a.expr, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_all_vars_in_expr(lhs, out);
            collect_all_vars_in_expr(rhs, out);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Old(x, _)
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_all_vars_in_expr(x, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_vars_in_expr(cond, out);
            collect_all_vars_in_block(then_blk, out);
            collect_all_vars_in_block(else_blk, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_all_vars_in_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_all_vars_in_expr(g, out);
                }
                collect_all_vars_in_expr(&a.body, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_all_vars_in_expr(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_all_vars_in_expr(el, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_all_vars_in_expr(v, out);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_all_vars_in_expr(body, out);
            for arm in arms {
                collect_all_vars_in_expr(&arm.body, out);
            }
        }
        Expr::Closure { body, .. } => collect_all_vars_in_expr(body, out),
        Expr::TierRpc { body, .. } => collect_all_vars_in_block(body, out),
    }
}

/// Collect variables moved anywhere inside `blk` (including inside conditional branches/expressions).
fn collect_any_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    collect_moved_in_block(blk, ip, var_types, moved);
    collect_cond_moved_in_block(blk, ip, var_types, false, false, moved);
}

/// Collect only unconditional top-level moves in `blk` (does NOT descend into `If`/loops/branches).
fn collect_uncond_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if name.starts_with("__ax_cs_val_") {
                    if let Expr::Var(vn, _) = peel_transparent(value) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_moved_in_expr(key, ip, var_types, moved);
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_moved_in_expr(v, ip, var_types, moved);
                }
            }
            Stmt::If { cond, .. } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
            }
            Stmt::While { cond, .. } | Stmt::ForIn { iter: cond, .. } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
            }
            Stmt::ForRange { start, end, .. } | Stmt::ParFor { start, end, .. } => {
                collect_moved_in_expr(start, ip, var_types, moved);
                collect_moved_in_expr(end, ip, var_types, moved);
            }
            Stmt::Spawn { body, .. } => {
                collect_any_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                collect_uncond_moved_in_block(body, ip, var_types, moved);
            }
        }
    }
    if let Some(t) = &blk.tail {
        collect_moved_in_expr(t, ip, var_types, moved);
    }
}

fn collect_moved_in_block(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    moved: &mut BTreeSet<String>,
) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                if name.starts_with("__ax_cs_val_") {
                    if let Expr::Var(vn, _) = peel_transparent(value) {
                        moved.insert(vn.clone());
                    }
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    collect_moved_in_expr(key, ip, var_types, moved);
                }
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                collect_moved_in_expr(value, ip, var_types, moved);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(v) = value {
                    collect_moved_in_expr(v, ip, var_types, moved);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
                collect_moved_in_block(then_blk, ip, var_types, moved);
                if let Some(eb) = else_blk {
                    collect_moved_in_block(eb, ip, var_types, moved);
                }
            }
            Stmt::While { cond, body, .. }
            | Stmt::ForIn {
                iter: cond, body, ..
            } => {
                collect_moved_in_expr(cond, ip, var_types, moved);
                collect_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_moved_in_expr(start, ip, var_types, moved);
                collect_moved_in_expr(end, ip, var_types, moved);
                collect_moved_in_block(body, ip, var_types, moved);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_moved_in_block(body, ip, var_types, moved);
            }
        }
    }
    if let Some(t) = &blk.tail {
        collect_moved_in_expr(t, ip, var_types, moved);
    }
}

fn make_retain_stmt(var: &str, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__retain".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

fn make_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    ip: &InterprocInfo,
) -> Stmt {
    if let Some(OwnedKind::Custom(idx)) = kinds.get(var) {
        return Stmt::ExprStmt {
            expr: Expr::Call {
                callee: ip.drop_fn_names[*idx].clone(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(var.into(), span),
                    span,
                }],
                span,
            },
            span,
        };
    }
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__drop".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

fn make_guarded_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    flags: &BTreeMap<String, String>,
    ip: &InterprocInfo,
) -> Stmt {
    let drop_stmt = make_drop_stmt(var, span, kinds, ip);
    if let Some(flag_name) = flags.get(var) {
        Stmt::If {
            cond: Expr::Var(flag_name.clone(), span),
            then_blk: Block {
                stmts: vec![drop_stmt],
                tail: None,
                span,
            },
            else_blk: None,
            span,
        }
    } else {
        drop_stmt
    }
}

fn make_clear_flag_stmt(flag_name: &str, span: Span) -> Stmt {
    Stmt::Assign {
        target: LValue::Var(flag_name.to_string(), span),
        op: AssignOp::Assign,
        value: Expr::BoolLit(false, span),
        span,
    }
}

fn expr_mentions_any(e: &Expr, names: &[(String, Span)]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut used = BTreeSet::new();
    collect_all_vars_in_expr(e, &mut used);
    names.iter().any(|(n, _)| used.contains(n))
}

fn wrap_arm_expr_in_block(
    expr: &mut Expr,
    val_branch: bool,
    visit: &mut impl FnMut(&mut Block, bool),
) {
    let sp = expr.span();
    let orig = std::mem::replace(expr, Expr::UnitLit(sp));
    let mut blk = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(orig)),
        span: sp,
    };
    visit(&mut blk, val_branch);
    if blk.stmts.is_empty() {
        *expr = *blk.tail.unwrap();
    } else {
        *expr = Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, sp)),
            then_blk: blk,
            else_blk: Block {
                stmts: Vec::new(),
                tail: None,
                span: sp,
            },
            span: sp,
        };
    }
}

// Descend into expressions, giving every branch block (including `Match` arms & guards)
// its own scoped `process_block` traversal so branch-local moves and drops stay isolated.
fn visit_expr_blocks(
    expr: &mut Expr,
    match_is_value: bool,
    visit: &mut impl FnMut(&mut Block, bool),
) {
    match expr {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit_expr_blocks(cond, true, visit);
            visit(then_blk, true);
            visit(else_blk, true);
        }
        Expr::Binary { lhs, rhs, .. } => {
            visit_expr_blocks(lhs, true, visit);
            visit_expr_blocks(rhs, true, visit);
        }
        Expr::Unary { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. } => visit_expr_blocks(expr, match_is_value, visit),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                visit_expr_blocks(&mut a.expr, true, visit);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    visit_expr_blocks(e, true, visit);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for e in elems {
                visit_expr_blocks(e, true, visit);
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, e) in fields {
                visit_expr_blocks(e, true, visit);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            visit_expr_blocks(scrutinee, true, visit);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    wrap_arm_expr_in_block(g, false, visit);
                }
                wrap_arm_expr_in_block(&mut arm.body, match_is_value, visit);
            }
        }
        Expr::Handle { body, arms, .. } => {
            visit_expr_blocks(body, match_is_value, visit);
            for arm in arms {
                visit_expr_blocks(&mut arm.body, true, visit);
            }
        }
        _ => {}
    }
}

fn expr_will_hoist_temp(
    e: &Expr,
    var_types: &BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    ip: &InterprocInfo,
) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Closure { .. }
        | Expr::Handle { .. }
        | Expr::TierRpc { .. } => false,
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                return false;
            }
            let takes = ip.fn_take_params.get(callee);
            args.iter().enumerate().any(|(idx, arg)| {
                if expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip) {
                    return true;
                }
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                !is_take
                    && infer_owned_ctor(&arg.expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some_and(|(_, k, _)| ip.owns(k))
            })
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(method.as_str(), "__drop" | "__retain" | "send") {
                return false;
            }
            let takes = ip.method_take_params(receiver, method, var_types);
            args.iter().enumerate().any(|(idx, arg)| {
                if expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip) {
                    return true;
                }
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false))
                    || is_container_store_arg(receiver, method, idx, var_types, ip);
                !is_take
                    && infer_owned_ctor(&arg.expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .is_some_and(|(_, k, _)| ip.owns(k))
            })
        }
        Expr::FieldAccess { expr, .. } => {
            expr_will_hoist_temp(expr, var_types, borrowed_vars, soa_ret_vars, ip)
                || infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                    .is_some_and(|(_, k, _)| ip.owns(k))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            if matches!(op, BinOp::And | BinOp::Or) {
                expr_will_hoist_temp(lhs, var_types, borrowed_vars, soa_ret_vars, ip)
            } else {
                expr_will_hoist_temp(lhs, var_types, borrowed_vars, soa_ret_vars, ip)
                    || expr_will_hoist_temp(rhs, var_types, borrowed_vars, soa_ret_vars, ip)
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::IfExpr { cond: x, .. }
        | Expr::Match { scrutinee: x, .. } => {
            expr_will_hoist_temp(x, var_types, borrowed_vars, soa_ret_vars, ip)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip)),
        Expr::VecLit { elems, .. } => elems
            .iter()
            .any(|el| expr_will_hoist_temp(el, var_types, borrowed_vars, soa_ret_vars, ip)),
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => {
                expr_will_hoist_temp(ex, var_types, borrowed_vars, soa_ret_vars, ip)
            }
            FormatPart::Lit(_) => false,
        }),
    }
}

fn should_bind_ord_prefix(
    e: &Expr,
    mode: ParamMode,
    is_owned_transfer: bool,
    var_types: &BTreeMap<String, TypeExpr>,
    ip: &InterprocInfo,
) -> bool {
    if mode == ParamMode::Mut {
        return false;
    }
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_) => false,
        Expr::Var(vn, _) => {
            if is_owned_transfer
                || mode == ParamMode::Take
                || vn.starts_with("__ax_tmp_")
                || vn.starts_with("__ax_ord_")
            {
                return false;
            }
            // Do not rebind owned-handle variables (would create a duplicate handle alias).
            // Scalar/copy variables MUST be bound so later hoisted operands cannot observe
            // or overwrite their pre-mutation value.
            var_types
                .get(vn)
                .and_then(|ty| ip.kind_from_type(ty))
                .is_none()
        }
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn bind_ord_prefix_expr(
    slot: &mut Expr,
    is_owned_transfer: bool,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    let sp = slot.span();
    let inferred_ty = infer_expr_type(slot, None, var_types, soa_ret_vars, ip);
    let owned_ctor = infer_owned_ctor(
        slot,
        inferred_ty.as_ref(),
        var_types,
        borrowed_vars,
        soa_ret_vars,
        ip,
    );
    let is_unit = matches!(inferred_ty, Some(TypeExpr::Unit));
    let mut val = if is_unit {
        std::mem::replace(slot, Expr::UnitLit(sp))
    } else {
        *counter += 1;
        let ord = format!("__ax_ord_{}", *counter);
        std::mem::replace(slot, Expr::Var(ord, sp))
    };
    {
        let mut live = outer_live.to_vec();
        live.extend(local_owned.iter().cloned());
        let mut nested = |body: &mut Block, val_branch: bool| {
            process_block(
                body,
                in_arena,
                val_branch,
                ip,
                &mut var_kinds.clone(),
                &mut var_types.clone(),
                &mut borrowed_vars.clone(),
                &mut soa_ret_vars.clone(),
                Vec::new(),
                &live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
        };
        visit_expr_blocks(&mut val, true, &mut nested);
    }
    disarm_moved_expr(
        &val,
        sp,
        ip,
        var_types,
        out,
        local_owned,
        outer_live,
        flags,
        moves_tracked,
    );
    if is_unit {
        out.push(Stmt::ExprStmt {
            expr: val,
            span: sp,
        });
        return;
    }
    let ord = match slot {
        Expr::Var(name, _) => name.clone(),
        _ => unreachable!(),
    };
    out.push(Stmt::Let {
        mutable: false,
        name: ord.clone(),
        ty: inferred_ty.clone(),
        value: val,
        span: sp,
    });
    if let Some(t) = inferred_ty {
        var_types.insert(ord.clone(), t);
    }
    if let Some((owned_ty, kind, prov)) = owned_ctor {
        var_kinds.insert(ord.clone(), kind);
        var_types.entry(ord.clone()).or_insert(owned_ty);
        if is_owned_transfer
            && prov == Provenance::Owned
            && ip.owns(kind)
            && (!in_arena || matches!(kind, OwnedKind::Custom(_)))
        {
            local_owned.push((ord, sp));
        }
    } else {
        borrowed_vars.insert(ord);
    }
}

#[allow(clippy::too_many_arguments)]
fn hoist_single_owned_temp(
    slot: &mut Expr,
    sp: Span,
    ty: TypeExpr,
    kind: OwnedKind,
    prov: Provenance,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    stmt_temps: &mut Vec<(String, Span)>,
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    *counter += 1;
    let tmp = format!("__ax_tmp_{}", *counter);
    let mut val = std::mem::replace(slot, Expr::Var(tmp.clone(), sp));
    if prov == Provenance::Mixed {
        *counter += 1;
        let flag = format!("__ax_live_{}_{}", tmp, *counter);
        out.push(Stmt::Let {
            mutable: true,
            name: flag.clone(),
            ty: Some(TypeExpr::Bool),
            value: Expr::BoolLit(false, sp),
            span: sp,
        });
        mark_owned_arms_set_flag_expr(&mut val, &flag, var_types, borrowed_vars, soa_ret_vars, ip);
        flags.insert(tmp.clone(), flag);
    }
    {
        let mut live = outer_live.to_vec();
        live.extend(local_owned.iter().cloned());
        let mut nested = |body: &mut Block, val_branch: bool| {
            process_block(
                body,
                in_arena,
                val_branch,
                ip,
                &mut var_kinds.clone(),
                &mut var_types.clone(),
                &mut borrowed_vars.clone(),
                &mut soa_ret_vars.clone(),
                Vec::new(),
                &live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
        };
        visit_expr_blocks(&mut val, true, &mut nested);
    }
    disarm_moved_expr(
        &val,
        sp,
        ip,
        var_types,
        out,
        local_owned,
        outer_live,
        flags,
        moves_tracked,
    );
    out.push(Stmt::Let {
        mutable: false,
        name: tmp.clone(),
        ty: Some(ty.clone()),
        value: val,
        span: sp,
    });
    var_kinds.insert(tmp.clone(), kind);
    var_types.insert(tmp.clone(), ty);
    stmt_temps.push((tmp, sp));
}

/// Hoist fresh owned temporaries passed as non-`take` call arguments or projected through
/// field access so they are deterministically dropped immediately after the enclosing statement,
/// while binding earlier operands left-to-right so evaluation order never changes.
#[allow(clippy::too_many_arguments)]
fn hoist_owned_temps_in_expr(
    e: &mut Expr,
    in_arena: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &BTreeSet<String>,
    out: &mut Vec<Stmt>,
    stmt_temps: &mut Vec<(String, Span)>,
    local_owned: &mut Vec<(String, Span)>,
    outer_live: &mut Vec<(String, Span)>,
    flags: &mut BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    match e {
        Expr::Call { callee, args, .. } => {
            if callee.ends_with("__drop") || callee.starts_with("__ax_drop_glue_") {
                return;
            }
            let takes = ip.fn_take_params.get(callee);
            let last_hoist = args.iter().enumerate().rev().find_map(|(idx, arg)| {
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let will_hoist =
                    expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip)
                        || (!is_take
                            && infer_owned_ctor(
                                &arg.expr,
                                None,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            )
                            .is_some_and(|(_, k, _)| ip.owns(k)));
                will_hoist.then_some(idx)
            });
            let Some(lh) = last_hoist else {
                return;
            };
            for (idx, arg) in args.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    &mut arg.expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_take = arg.mode == ParamMode::Take
                    || takes.is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let mut hoisted_self = false;
                if !is_take {
                    if let Some((ty, kind, prov)) = infer_owned_ctor(
                        &arg.expr,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    ) {
                        if ip.owns(kind) {
                            hoist_single_owned_temp(
                                &mut arg.expr,
                                arg.span,
                                ty,
                                kind,
                                prov,
                                in_arena,
                                ip,
                                var_kinds,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                out,
                                stmt_temps,
                                local_owned,
                                outer_live,
                                flags,
                                counter,
                                inserted,
                                moves_tracked,
                            );
                            hoisted_self = true;
                        }
                    }
                }
                if !hoisted_self
                    && idx < lh
                    && should_bind_ord_prefix(&arg.expr, arg.mode, is_take, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        &mut arg.expr,
                        is_take,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(method.as_str(), "__drop" | "__retain" | "send") {
                return;
            }
            let takes = ip.method_take_params(receiver, method, var_types).cloned();
            let last_hoist = args.iter().enumerate().rev().find_map(|(idx, arg)| {
                let is_take = arg.mode == ParamMode::Take
                    || takes
                        .as_ref()
                        .is_some_and(|tv| tv.get(idx).copied().unwrap_or(false))
                    || is_container_store_arg(receiver, method, idx, var_types, ip);
                let will_hoist =
                    expr_will_hoist_temp(&arg.expr, var_types, borrowed_vars, soa_ret_vars, ip)
                        || (!is_take
                            && infer_owned_ctor(
                                &arg.expr,
                                None,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                ip,
                            )
                            .is_some_and(|(_, k, _)| ip.owns(k)));
                will_hoist.then_some(idx)
            });
            let Some(lh) = last_hoist else {
                return;
            };
            for (idx, arg) in args.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    &mut arg.expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_container_store =
                    is_container_store_arg(receiver, method, idx, var_types, ip);
                let is_take = arg.mode == ParamMode::Take
                    || takes
                        .as_ref()
                        .is_some_and(|tv| tv.get(idx).copied().unwrap_or(false));
                let mut hoisted_self = false;
                if !is_take && !is_container_store {
                    if let Some((ty, kind, prov)) = infer_owned_ctor(
                        &arg.expr,
                        None,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    ) {
                        if ip.owns(kind) {
                            hoist_single_owned_temp(
                                &mut arg.expr,
                                arg.span,
                                ty,
                                kind,
                                prov,
                                in_arena,
                                ip,
                                var_kinds,
                                var_types,
                                borrowed_vars,
                                soa_ret_vars,
                                out,
                                stmt_temps,
                                local_owned,
                                outer_live,
                                flags,
                                counter,
                                inserted,
                                moves_tracked,
                            );
                            hoisted_self = true;
                        }
                    }
                }
                if !hoisted_self
                    && idx < lh
                    && should_bind_ord_prefix(
                        &arg.expr,
                        arg.mode,
                        is_take || is_container_store,
                        var_types,
                        ip,
                    )
                {
                    bind_ord_prefix_expr(
                        &mut arg.expr,
                        is_take,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::FieldAccess { expr, span, .. } => {
            hoist_owned_temps_in_expr(
                expr,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                out,
                stmt_temps,
                local_owned,
                outer_live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
            if let Some((ty, kind, prov)) =
                infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
            {
                if ip.owns(kind) {
                    hoist_single_owned_temp(
                        expr.as_mut(),
                        *span,
                        ty,
                        kind,
                        prov,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            if matches!(op, BinOp::And | BinOp::Or) {
                // Never hoist temporaries out of a short-circuit RHS; desugar_short_circuit_expr
                // already converts short-circuit operators with RHS temporaries/moves into `if`.
                hoist_owned_temps_in_expr(
                    lhs,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                return;
            }
            let rhs_hoists = expr_will_hoist_temp(rhs, var_types, borrowed_vars, soa_ret_vars, ip);
            hoist_owned_temps_in_expr(
                lhs,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                out,
                stmt_temps,
                local_owned,
                outer_live,
                flags,
                counter,
                inserted,
                moves_tracked,
            );
            if rhs_hoists {
                if should_bind_ord_prefix(lhs, ParamMode::Read, false, var_types, ip) {
                    bind_ord_prefix_expr(
                        lhs.as_mut(),
                        false,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
                hoist_owned_temps_in_expr(
                    rhs,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
            }
        }
        Expr::Unary { expr: x, .. }
        | Expr::TableIndex { key: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::IfExpr { cond: x, .. }
        | Expr::Match { scrutinee: x, .. } => hoist_owned_temps_in_expr(
            x,
            in_arena,
            ip,
            var_kinds,
            var_types,
            borrowed_vars,
            soa_ret_vars,
            out,
            stmt_temps,
            local_owned,
            outer_live,
            flags,
            counter,
            inserted,
            moves_tracked,
        ),
        Expr::StructLit { name, fields, .. } => {
            let owned_fields = ip.struct_owned_fields.get(name);
            let Some(lh) = fields.iter().enumerate().rev().find_map(|(idx, (_, v))| {
                expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, (fname, v)) in fields.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    v,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_owned_field = owned_fields.is_some_and(|of| of.contains(fname));
                if idx < lh
                    && should_bind_ord_prefix(v, ParamMode::Read, is_owned_field, var_types, ip)
                {
                    bind_ord_prefix_expr(
                        v,
                        is_owned_field,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::VariantLit { fields, .. } => {
            let Some(lh) = fields.iter().enumerate().rev().find_map(|(idx, (_, v))| {
                expr_will_hoist_temp(v, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, (_, v)) in fields.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    v,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if idx < lh && should_bind_ord_prefix(v, ParamMode::Read, false, var_types, ip) {
                    bind_ord_prefix_expr(
                        v,
                        false,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            let Some(lh) = elems.iter().enumerate().rev().find_map(|(idx, el)| {
                expr_will_hoist_temp(el, var_types, borrowed_vars, soa_ret_vars, ip).then_some(idx)
            }) else {
                return;
            };
            for (idx, el) in elems.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                hoist_owned_temps_in_expr(
                    el,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    out,
                    stmt_temps,
                    local_owned,
                    outer_live,
                    flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if idx < lh && should_bind_ord_prefix(el, ParamMode::Read, false, var_types, ip) {
                    bind_ord_prefix_expr(
                        el,
                        false,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
            }
        }
        Expr::FormatStr { parts, .. } => {
            let Some(lh) = parts.iter().enumerate().rev().find_map(|(idx, p)| match p {
                FormatPart::Expr(ex) => {
                    expr_will_hoist_temp(ex, var_types, borrowed_vars, soa_ret_vars, ip)
                        .then_some(idx)
                }
                FormatPart::Lit(_) => None,
            }) else {
                return;
            };
            for (idx, p) in parts.iter_mut().enumerate() {
                if idx > lh {
                    break;
                }
                if let FormatPart::Expr(ex) = p {
                    hoist_owned_temps_in_expr(
                        ex,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        out,
                        stmt_temps,
                        local_owned,
                        outer_live,
                        flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    if idx < lh && should_bind_ord_prefix(ex, ParamMode::Read, false, var_types, ip)
                    {
                        bind_ord_prefix_expr(
                            ex,
                            false,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            out,
                            local_owned,
                            outer_live,
                            flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    }
                }
            }
        }
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Old(_, _)
        | Expr::Hole { .. }
        | Expr::Handle { .. }
        | Expr::Closure { .. }
        | Expr::TierRpc { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn disarm_var_name(
    vn: &str,
    span: Span,
    out: &mut Vec<Stmt>,
    local_owned: &mut Vec<(String, Span)>,
    inherited: &mut Vec<(String, Span)>,
    flags: &BTreeMap<String, String>,
    moves_tracked: &mut usize,
) {
    if let Some(flag_name) = flags.get(vn) {
        out.push(make_clear_flag_stmt(flag_name, span));
    }
    for live in [local_owned, inherited] {
        let before = live.len();
        live.retain(|(n, _)| n != vn);
        *moves_tracked += before - live.len();
    }
}

#[allow(clippy::too_many_arguments)]
fn disarm_moved_expr(
    e: &Expr,
    span: Span,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    out: &mut Vec<Stmt>,
    local_owned: &mut Vec<(String, Span)>,
    inherited: &mut Vec<(String, Span)>,
    flags: &BTreeMap<String, String>,
    moves_tracked: &mut usize,
) {
    let mut moved_now = BTreeSet::new();
    collect_moved_in_expr(e, ip, var_types, &mut moved_now);
    if !moved_now.is_empty() {
        for vn in &moved_now {
            if let Some(flag_name) = flags.get(vn) {
                out.push(make_clear_flag_stmt(flag_name, span));
            }
        }
        for live in [local_owned, inherited] {
            let before = live.len();
            live.retain(|(vn, _)| !moved_now.contains(vn));
            *moves_tracked += before - live.len();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_block(
    blk: &mut Block,
    in_arena: bool,
    is_value_branch: bool,
    ip: &InterprocInfo,
    var_kinds: &mut BTreeMap<String, OwnedKind>,
    var_types: &mut BTreeMap<String, TypeExpr>,
    borrowed_vars: &mut BTreeSet<String>,
    soa_ret_vars: &mut BTreeSet<String>,
    initial_owned: Vec<(String, Span)>,
    outer_live: &[(String, Span)],
    inherited_flags: &BTreeMap<String, String>,
    counter: &mut usize,
    inserted: &mut usize,
    moves_tracked: &mut usize,
) {
    let mut cond_moved = BTreeSet::new();
    collect_cond_moved_in_block(blk, ip, var_types, false, false, &mut cond_moved);

    let mut escaped = BTreeSet::new();
    collect_escaped_in_block(blk, ip, var_types, true, &cond_moved, &mut escaped);

    let ends_with_return = block_always_terminates(blk);
    let mut outer_live = outer_live.to_vec();
    let mut flags = inherited_flags.clone();
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len() + 4);
    let mut local_owned: Vec<(String, Span)> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    for (n, sp) in initial_owned {
        if !in_arena && !escaped.contains(&n) && seen_names.insert(n.clone()) {
            if cond_moved.contains(&n) {
                *counter += 1;
                let flag = format!("__ax_live_{}_{}", n, *counter);
                out.push(Stmt::Let {
                    mutable: true,
                    name: flag.clone(),
                    ty: Some(TypeExpr::Bool),
                    value: Expr::BoolLit(true, sp),
                    span: sp,
                });
                flags.insert(n.clone(), flag);
            }
            local_owned.push((n, sp));
        }
    }

    for mut stmt in orig {
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let sp = *span;
                let bname = name.clone();
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    value,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let is_soa_read = is_soa_read_binding(&bname);
                let pre_owned_ctor = if !is_soa_read && !bname.starts_with("__ax_cs_val_") {
                    infer_owned_ctor(
                        value,
                        ty.as_ref(),
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        ip,
                    )
                } else {
                    None
                };
                let mut mixed_flag_allocated = false;
                if let Some((_, kind, Provenance::Mixed)) = pre_owned_ctor {
                    if ip.owns(kind)
                        && (!in_arena || matches!(kind, OwnedKind::Custom(_)))
                        && !escaped.contains(&bname)
                    {
                        *counter += 1;
                        let flag = format!("__ax_live_{}_{}", bname, *counter);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: flag.clone(),
                            ty: Some(TypeExpr::Bool),
                            value: Expr::BoolLit(false, sp),
                            span: sp,
                        });
                        mark_owned_arms_set_flag_expr(
                            value,
                            &flag,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            ip,
                        );
                        flags.insert(bname.clone(), flag);
                        mixed_flag_allocated = true;
                    }
                }
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(value, true, &mut nested);
                }
                // Disarm any handles moved via `take` or struct init while evaluating RHS!
                disarm_moved_expr(
                    value,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                // Packetized `Channel<Struct>.send(...)` binds `__ax_cs_val_*` temporarily to
                // serialize its fields into the `Ctx` packet; ownership transfers to the receiver.
                if bname.starts_with("__ax_cs_val_") {
                    if let Expr::Var(vn, _) = peel_transparent(value) {
                        disarm_var_name(
                            vn,
                            sp,
                            &mut out,
                            &mut local_owned,
                            &mut outer_live,
                            &flags,
                            moves_tracked,
                        );
                    }
                    if let Some(t) = ty
                        .clone()
                        .or_else(|| infer_expr_type(value, None, var_types, soa_ret_vars, ip))
                    {
                        var_types.insert(bname, t);
                    }
                    out.push(stmt);
                    for (tn, tsp) in stmt_temps.iter().rev() {
                        out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                    continue;
                }
                if let Expr::Call { callee, .. } = value {
                    if ip.soa_ret_fns.contains(callee) {
                        soa_ret_vars.insert(bname.clone());
                    }
                }
                let inferred_ty = ty
                    .clone()
                    .or_else(|| infer_expr_type(value, None, var_types, soa_ret_vars, ip));
                if let Some(ref it) = inferred_ty {
                    var_types.insert(bname.clone(), it.clone());
                }
                let mut alloc_flag_for: Option<(String, Span)> = None;
                if is_soa_read {
                    borrowed_vars.insert(bname.clone());
                } else if let Some((owned_ty, kind, prov)) = pre_owned_ctor {
                    var_kinds.insert(bname.clone(), kind);
                    var_types.entry(bname.clone()).or_insert(owned_ty);
                    borrowed_vars.remove(&bname);
                    if ip.owns(kind)
                        && (!in_arena || matches!(kind, OwnedKind::Custom(_)))
                        && !escaped.contains(&bname)
                        && seen_names.insert(bname.clone())
                    {
                        if prov == Provenance::Owned
                            && !mixed_flag_allocated
                            && cond_moved.contains(&bname)
                        {
                            *counter += 1;
                            let flag = format!("__ax_live_{}_{}", bname, *counter);
                            flags.insert(bname.clone(), flag.clone());
                            alloc_flag_for = Some((flag, sp));
                        }
                        local_owned.push((bname, sp));
                    }
                } else if expr_provenance(value, var_types, borrowed_vars, soa_ret_vars, ip)
                    == Provenance::Borrowed
                {
                    borrowed_vars.insert(bname.clone());
                }
                out.push(stmt);
                if let Some((flag, fsp)) = alloc_flag_for {
                    out.push(Stmt::Let {
                        mutable: true,
                        name: flag,
                        ty: Some(TypeExpr::Bool),
                        value: Expr::BoolLit(true, fsp),
                        span: fsp,
                    });
                }
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::ExprStmt { expr, span } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    expr,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                let discard_owned =
                    infer_owned_ctor(expr, None, var_types, borrowed_vars, soa_ret_vars, ip)
                        .filter(|(_, k, _)| ip.owns(*k));
                let mut discard_tmp_and_flag: Option<(String, Option<String>)> = None;
                if let Some((_, _, prov)) = &discard_owned {
                    *counter += 1;
                    let tmp = format!("__ax_tmp_{}", *counter);
                    let flag = if *prov == Provenance::Mixed {
                        *counter += 1;
                        let fl = format!("__ax_live_{}_{}", tmp, *counter);
                        out.push(Stmt::Let {
                            mutable: true,
                            name: fl.clone(),
                            ty: Some(TypeExpr::Bool),
                            value: Expr::BoolLit(false, sp),
                            span: sp,
                        });
                        mark_owned_arms_set_flag_expr(
                            expr,
                            &fl,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            ip,
                        );
                        flags.insert(tmp.clone(), fl.clone());
                        Some(fl)
                    } else {
                        None
                    };
                    discard_tmp_and_flag = Some((tmp, flag));
                }
                let match_val = discard_owned.is_some();
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(expr, match_val, &mut nested);
                }
                disarm_moved_expr(
                    expr,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                if let Some((ty, kind, _)) = discard_owned {
                    let (tmp, _) = discard_tmp_and_flag.unwrap();
                    let owned_expr = std::mem::replace(expr, Expr::UnitLit(sp));
                    out.push(Stmt::Let {
                        mutable: false,
                        name: tmp.clone(),
                        ty: Some(ty.clone()),
                        value: owned_expr,
                        span: sp,
                    });
                    var_kinds.insert(tmp.clone(), kind);
                    var_types.insert(tmp.clone(), ty);
                    out.push(make_guarded_drop_stmt(&tmp, sp, var_kinds, &flags, ip));
                    *inserted += 1;
                } else {
                    out.push(stmt);
                }
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                let val_hoists =
                    expr_will_hoist_temp(value, var_types, borrowed_vars, soa_ret_vars, ip);
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    hoist_owned_temps_in_expr(
                        key,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        &mut out,
                        &mut stmt_temps,
                        &mut local_owned,
                        &mut outer_live,
                        &mut flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    if val_hoists
                        && should_bind_ord_prefix(key, ParamMode::Read, false, var_types, ip)
                    {
                        bind_ord_prefix_expr(
                            key,
                            false,
                            in_arena,
                            ip,
                            var_kinds,
                            var_types,
                            borrowed_vars,
                            soa_ret_vars,
                            &mut out,
                            &mut local_owned,
                            &mut outer_live,
                            &mut flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    }
                }
                hoist_owned_temps_in_expr(
                    value,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } =
                        target
                    {
                        visit_expr_blocks(key, true, &mut nested);
                    }
                    visit_expr_blocks(value, true, &mut nested);
                }
                disarm_moved_expr(
                    value,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                out.push(stmt);
                for (tn, tsp) in stmt_temps.iter().rev() {
                    out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
            Stmt::Return { value, span }
            | Stmt::Fail {
                message: value,
                span,
                ..
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                if let Some(rv) = value.as_mut() {
                    hoist_owned_temps_in_expr(
                        rv,
                        in_arena,
                        ip,
                        var_kinds,
                        var_types,
                        borrowed_vars,
                        soa_ret_vars,
                        &mut out,
                        &mut stmt_temps,
                        &mut local_owned,
                        &mut outer_live,
                        &mut flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                    {
                        let mut live = outer_live.to_vec();
                        live.extend(local_owned.iter().cloned());
                        let mut nested = |body: &mut Block, val_branch: bool| {
                            process_block(
                                body,
                                in_arena,
                                val_branch,
                                ip,
                                &mut var_kinds.clone(),
                                &mut var_types.clone(),
                                &mut borrowed_vars.clone(),
                                &mut soa_ret_vars.clone(),
                                Vec::new(),
                                &live,
                                &flags,
                                counter,
                                inserted,
                                moves_tracked,
                            );
                        };
                        visit_expr_blocks(rv, true, &mut nested);
                    }
                    disarm_moved_expr(
                        rv,
                        sp,
                        ip,
                        var_types,
                        &mut out,
                        &mut local_owned,
                        &mut outer_live,
                        &flags,
                        moves_tracked,
                    );
                }
                let ret_var = value.as_ref().and_then(|rv| match peel_transparent(rv) {
                    Expr::Var(vn, _) => Some(vn.clone()),
                    _ => None,
                });
                // Drop all live owned handles (stmt_temps + local + outer) EXCEPT the returned var!
                let mut to_drop: Vec<(String, Span)> = Vec::new();
                for item in stmt_temps.iter().rev() {
                    to_drop.push(item.clone());
                }
                for item in local_owned.iter().rev() {
                    if ret_var.as_deref() != Some(item.0.as_str()) {
                        to_drop.push(item.clone());
                    }
                }
                for item in outer_live.iter().rev() {
                    if !escaped.contains(&item.0) && ret_var.as_deref() != Some(item.0.as_str()) {
                        to_drop.push(item.clone());
                    }
                }
                if !to_drop.is_empty() {
                    if let Some(rv) = value.as_ref() {
                        if expr_mentions_any(rv, &to_drop)
                            || to_drop.iter().any(|(v, _)| {
                                matches!(var_kinds.get(v), Some(OwnedKind::Custom(_)))
                            })
                        {
                            *counter += 1;
                            let tmp = format!("__ax_drop_ret_{}", *counter);
                            let rv_owned = value.take().unwrap();
                            out.push(Stmt::Let {
                                mutable: false,
                                name: tmp.clone(),
                                ty: None,
                                value: rv_owned,
                                span: sp,
                            });
                            for (vn, dsp) in &to_drop {
                                out.push(make_guarded_drop_stmt(vn, *dsp, var_kinds, &flags, ip));
                                *inserted += 1;
                            }
                            *value = Some(Expr::Var(tmp, sp));
                            out.push(stmt);
                            continue;
                        }
                    }
                    for (vn, dsp) in &to_drop {
                        out.push(make_guarded_drop_stmt(vn, *dsp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
                out.push(stmt);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                let sp = *span;
                let mut stmt_temps = Vec::new();
                hoist_owned_temps_in_expr(
                    cond,
                    in_arena,
                    ip,
                    var_kinds,
                    var_types,
                    borrowed_vars,
                    soa_ret_vars,
                    &mut out,
                    &mut stmt_temps,
                    &mut local_owned,
                    &mut outer_live,
                    &mut flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |body: &mut Block, val_branch: bool| {
                        process_block(
                            body,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(cond, true, &mut nested);
                }
                disarm_moved_expr(
                    cond,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                if !stmt_temps.is_empty() {
                    *counter += 1;
                    let ctmp = format!("__ax_cond_{}", *counter);
                    let orig_cond = std::mem::replace(cond, Expr::Var(ctmp.clone(), sp));
                    out.push(Stmt::Let {
                        mutable: false,
                        name: ctmp,
                        ty: Some(TypeExpr::Bool),
                        value: orig_cond,
                        span: sp,
                    });
                    for (tn, tsp) in stmt_temps.iter().rev() {
                        out.push(make_guarded_drop_stmt(tn, *tsp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                process_block(
                    then_blk,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                if let Some(eb) = else_blk {
                    process_block(
                        eb,
                        in_arena,
                        false,
                        ip,
                        &mut var_kinds.clone(),
                        &mut var_types.clone(),
                        &mut borrowed_vars.clone(),
                        &mut soa_ret_vars.clone(),
                        Vec::new(),
                        &live,
                        &flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                }
                out.push(stmt);
            }
            Stmt::While {
                cond, body, span, ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(cond, true, &mut nested);
                }
                disarm_moved_expr(
                    cond,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
                ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(iter, true, &mut nested);
                }
                disarm_moved_expr(
                    iter,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut inner_types = var_types.clone();
                if let Some(TypeExpr::Named(rn)) =
                    infer_expr_type(iter, None, var_types, soa_ret_vars, ip)
                {
                    if let Some(elem) = rn.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        inner_types.insert(var.clone(), TypeExpr::Named(elem.trim().to_string()));
                    }
                }
                let mut inner_borrowed = borrowed_vars.clone();
                inner_borrowed.insert(var.clone());
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut inner_types,
                    &mut inner_borrowed,
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::ForRange {
                start,
                end,
                body,
                span,
                ..
            }
            | Stmt::ParFor {
                start,
                end,
                body,
                span,
                ..
            } => {
                let sp = *span;
                {
                    let mut live = outer_live.to_vec();
                    live.extend(local_owned.iter().cloned());
                    let mut nested = |b: &mut Block, val_branch: bool| {
                        process_block(
                            b,
                            in_arena,
                            val_branch,
                            ip,
                            &mut var_kinds.clone(),
                            &mut var_types.clone(),
                            &mut borrowed_vars.clone(),
                            &mut soa_ret_vars.clone(),
                            Vec::new(),
                            &live,
                            &flags,
                            counter,
                            inserted,
                            moves_tracked,
                        );
                    };
                    visit_expr_blocks(start, true, &mut nested);
                    visit_expr_blocks(end, true, &mut nested);
                }
                disarm_moved_expr(
                    start,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                disarm_moved_expr(
                    end,
                    sp,
                    ip,
                    var_types,
                    &mut out,
                    &mut local_owned,
                    &mut outer_live,
                    &flags,
                    moves_tracked,
                );
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                process_block(
                    body,
                    in_arena,
                    false,
                    ip,
                    &mut var_kinds.clone(),
                    &mut var_types.clone(),
                    &mut borrowed_vars.clone(),
                    &mut soa_ret_vars.clone(),
                    Vec::new(),
                    &live,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::Spawn { body, span } => {
                // 1. Collect all outer owners moved via `take` / struct packing anywhere inside
                // `spawn`: ownership transfers unconditionally to the spawned worker thread once
                // `spawn` executes, so disarm from BOTH `local_owned` and `outer_live` (and clear
                // any enclosing drop flag), and pass them as `spawn_initial_owned` so the worker
                // drops them if an inner branch skips moving them.
                let mut moved_in_spawn = BTreeSet::new();
                collect_any_moved_in_block(body, ip, var_types, &mut moved_in_spawn);
                let mut spawn_initial_owned: Vec<(String, Span)> = Vec::new();
                for vn in &moved_in_spawn {
                    let was_live = local_owned.iter().any(|(n, _)| n == vn)
                        || outer_live.iter().any(|(n, _)| n == vn);
                    if was_live && var_kinds.get(vn).is_some_and(|k| ip.owns(*k)) {
                        spawn_initial_owned.push((vn.clone(), *span));
                    }
                }
                for vn in &moved_in_spawn {
                    disarm_var_name(
                        vn,
                        *span,
                        &mut out,
                        &mut local_owned,
                        &mut outer_live,
                        &flags,
                        moves_tracked,
                    );
                }
                // 2. Retain any borrowed `Channel` before spawning so parent & worker share it safely!
                let mut used_in_spawn = BTreeSet::new();
                collect_all_vars_in_block(body, &mut used_in_spawn);
                for vn in &used_in_spawn {
                    if !moved_in_spawn.contains(vn)
                        && !ip.interpreter
                        && var_kinds.get(vn) == Some(&OwnedKind::Channel)
                    {
                        out.push(make_retain_stmt(vn, *span));
                        spawn_initial_owned.push((vn.clone(), *span));
                    }
                }
                // 3. Process the spawned body independently (worker owns its own locals,
                // transferred owners, & retained Channels!).
                let mut vkb = var_kinds.clone();
                let mut vtb = var_types.clone();
                let mut bvb = borrowed_vars.clone();
                for (n, _) in &spawn_initial_owned {
                    bvb.remove(n);
                }
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    false,
                    false,
                    ip,
                    &mut vkb,
                    &mut vtb,
                    &mut bvb,
                    &mut srb,
                    spawn_initial_owned,
                    &[],
                    &BTreeMap::new(),
                    counter,
                    inserted,
                    moves_tracked,
                );
                out.push(stmt);
            }
            Stmt::Arena { body, .. } => {
                let mut combined = outer_live.to_vec();
                combined.extend(local_owned.iter().cloned());
                let mut vkb = var_kinds.clone();
                let mut vtb = var_types.clone();
                let mut bvb = borrowed_vars.clone();
                let mut srb = soa_ret_vars.clone();
                process_block(
                    body,
                    true,
                    false,
                    ip,
                    &mut vkb,
                    &mut vtb,
                    &mut bvb,
                    &mut srb,
                    Vec::new(),
                    &combined,
                    &flags,
                    counter,
                    inserted,
                    moves_tracked,
                );
                // Only unconditionally moved outer owners without a dynamic drop flag are disarmed
                // statically on exit from `arena`; flag-governed conditional moves remain guarded.
                let mut moved_in_arena = BTreeSet::new();
                collect_uncond_moved_in_block(body, ip, var_types, &mut moved_in_arena);
                moved_in_arena.retain(|vn| !flags.contains_key(vn));
                if !moved_in_arena.is_empty() {
                    let before = local_owned.len();
                    local_owned.retain(|(vn, _)| !moved_in_arena.contains(vn));
                    *moves_tracked += before - local_owned.len();
                    outer_live.retain(|(vn, _)| !moved_in_arena.contains(vn));
                }
                out.push(stmt);
            }
            _ => out.push(stmt),
        }
    }

    // Normal scope exit: process tail expression, hoist tail temporaries, disarm moves/transfers,
    // then drop remaining live `local_owned` (+ tail temps) in reverse LIFO order!
    if !ends_with_return {
        let mut tail_temps = Vec::new();
        if let Some(tail_expr) = blk.tail.as_mut() {
            let tail_span = tail_expr.span();
            hoist_owned_temps_in_expr(
                tail_expr,
                in_arena,
                ip,
                var_kinds,
                var_types,
                borrowed_vars,
                soa_ret_vars,
                &mut out,
                &mut tail_temps,
                &mut local_owned,
                &mut outer_live,
                &mut flags,
                counter,
                inserted,
                moves_tracked,
            );
            {
                let mut live = outer_live.to_vec();
                live.extend(local_owned.iter().cloned());
                let mut nested = |body: &mut Block, val_branch: bool| {
                    process_block(
                        body,
                        in_arena,
                        val_branch,
                        ip,
                        &mut var_kinds.clone(),
                        &mut var_types.clone(),
                        &mut borrowed_vars.clone(),
                        &mut soa_ret_vars.clone(),
                        Vec::new(),
                        &live,
                        &flags,
                        counter,
                        inserted,
                        moves_tracked,
                    );
                };
                visit_expr_blocks(tail_expr, true, &mut nested);
            }
            disarm_moved_expr(
                tail_expr,
                tail_span,
                ip,
                var_types,
                &mut out,
                &mut local_owned,
                &mut outer_live,
                &flags,
                moves_tracked,
            );
            // If tail directly returns a handle variable (even wrapped in sanitize/declassify),
            // do not drop it (ownership transfers to caller/enclosing let).
            if let Expr::Var(vn, _) = peel_transparent(tail_expr) {
                if is_value_branch {
                    if let Some(flag_name) = flags.get(vn) {
                        out.push(make_clear_flag_stmt(flag_name, tail_span));
                    }
                }
                local_owned.retain(|(n, _)| n != vn);
            }
        }
        let mut to_drop: Vec<(String, Span)> = Vec::new();
        for item in tail_temps.iter().rev() {
            to_drop.push(item.clone());
        }
        for item in local_owned.iter().rev() {
            to_drop.push(item.clone());
        }
        if !to_drop.is_empty() {
            if let Some(tail_expr) = blk.tail.as_ref() {
                if expr_mentions_any(tail_expr, &to_drop)
                    || to_drop
                        .iter()
                        .any(|(v, _)| matches!(var_kinds.get(v), Some(OwnedKind::Custom(_))))
                {
                    *counter += 1;
                    let tmp = format!("__ax_drop_tail_{}", *counter);
                    let s = blk.span;
                    let t_owned = *blk.tail.take().unwrap();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: tmp.clone(),
                        ty: None,
                        value: t_owned,
                        span: s,
                    });
                    for (vn, sp) in &to_drop {
                        out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                    blk.tail = Some(Box::new(Expr::Var(tmp, s)));
                } else {
                    for (vn, sp) in &to_drop {
                        out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                        *inserted += 1;
                    }
                }
            } else {
                for (vn, sp) in &to_drop {
                    out.push(make_guarded_drop_stmt(vn, *sp, var_kinds, &flags, ip));
                    *inserted += 1;
                }
            }
        }
    }

    blk.stmts = out;
}
