//! Axiom v2.2 Concurrent Ownership & Multi-Threaded Lowering Pass (`concurrent.rs`).
//!
//! 1. `lower_channel_structs`: Lowers `Channel<MyStruct>` into atomic zero-interleaving heap
//!    packets (`Ctx.alloc` / `Ctx.set` / `Ctx.get_*` / `Ctx.free`) sent through `AxChannel`'s
//!    mutex-protected ring buffer (works for MPSC & MPMC with zero word interleaving!).
//! 2. `outline_spawns`: Outlines every `spawn { ... }` block (AFTER `drop_pass` inserts atomic
//!    `Channel.__retain()` and worker-side `__drop()`) into a real top-level pthread worker
//!    `fn __ax_spawn_worker_K(__ctx: Ctx) -> u64` invoked via `Task.spawn(worker, ctx)` —
//!    unlocking true concurrent OS pthreads across LLVM Native, Apple Silicon ARM64 `MAP_JIT`,
//!    AND Linux x86_64 `mmap` JIT from a single shared lowering pass!

use crate::ast::*;
use crate::verify::check::{parse_channel_elem_ty, parse_map_kv_tys};
use std::collections::{BTreeMap, BTreeSet};

fn ctx_get_method_for_ty(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::F64 => "get_f64",
        TypeExpr::I64 => "get_i64",
        TypeExpr::Bool => "get_bool",
        TypeExpr::Str => "get_ptr",
        TypeExpr::Named(_) => "get_ptr",
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ctx_get_method_for_ty(inner),
        _ => "get_u64",
    }
}

fn infer_local_ty(
    e: &Expr,
    ty_ann: Option<&TypeExpr>,
    vars: &BTreeMap<String, TypeExpr>,
    fn_rets: &BTreeMap<String, TypeExpr>,
) -> TypeExpr {
    if let Some(t) = ty_ann {
        return t.clone();
    }
    match e {
        Expr::IntLit(v, _) => {
            if *v < 0 {
                TypeExpr::I64
            } else {
                TypeExpr::U64
            }
        }
        Expr::FloatLit(_, _) => TypeExpr::F64,
        Expr::BoolLit(_, _) => TypeExpr::Bool,
        Expr::StrLit(_, _) | Expr::FormatStr { .. } => TypeExpr::Str,
        Expr::Var(n, _) => vars.get(n).cloned().unwrap_or(TypeExpr::U64),
        Expr::StructLit { name, .. } => TypeExpr::Named(name.clone()),
        Expr::VariantLit { typestate, .. } => TypeExpr::Named(typestate.clone()),
        Expr::Call { callee, .. } => fn_rets.get(callee).cloned().unwrap_or(TypeExpr::U64),
        Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Comptime { expr, .. } => infer_local_ty(expr, None, vars, fn_rets),
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if method == "new" {
                if receiver == "Vec" {
                    return TypeExpr::Named("Vec".into());
                }
                if receiver == "Map" {
                    return TypeExpr::Named("Map".into());
                }
                if receiver == "StrMap" {
                    return TypeExpr::Named("Map<str,u64>".into());
                }
                if receiver == "Channel" {
                    return TypeExpr::Named("Channel".into());
                }
                if receiver.starts_with("Channel<")
                    || receiver.starts_with("Map<")
                    || receiver.starts_with("Vec<")
                {
                    return TypeExpr::Named(receiver.clone());
                }
            }
            match (receiver.as_str(), method.as_str()) {
                ("Vec", "new_f64") => return TypeExpr::Named("Vec<f64>".into()),
                ("Vec", "new_str") => return TypeExpr::Named("Vec<str>".into()),
                ("Map", "new_str") => return TypeExpr::Named("Map<str,u64>".into()),
                ("Tensor", _) => return TypeExpr::Named("Tensor".into()),
                ("Ctx", "alloc") => return TypeExpr::Named("Ctx".into()),
                ("Ctx", "get_f64") => return TypeExpr::F64,
                ("Ctx", "get_i64") => return TypeExpr::I64,
                ("Ctx", "get_bool") => return TypeExpr::Bool,
                ("Ctx", "get_ptr") => return TypeExpr::Named("Ctx".into()),
                ("Str", "concat") | ("Fs", "read_text") | ("Net", "http_get" | "http_post") => {
                    return TypeExpr::Str
                }
                _ => {}
            }
            if let Some(TypeExpr::Named(rn)) = vars.get(receiver) {
                if method == "recv" {
                    if let Some(et) = parse_channel_elem_ty(rn) {
                        return et;
                    }
                }
                if method == "get" {
                    if let Some((_, vt)) = parse_map_kv_tys(rn) {
                        return vt;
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
                    return TypeExpr::Named("Tensor".into());
                }
                if rn == "Tensor" && matches!(method.as_str(), "get" | "sum" | "mse_loss") {
                    return TypeExpr::F64;
                }
                if rn == "Vec<f64>" && matches!(method.as_str(), "get" | "get_unchecked" | "sum") {
                    return TypeExpr::F64;
                }
                if rn == "Vec<str>" && matches!(method.as_str(), "get" | "get_unchecked") {
                    return TypeExpr::Str;
                }
            }
            TypeExpr::U64
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            if matches!(
                op,
                BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or
            ) {
                TypeExpr::Bool
            } else {
                let lt = infer_local_ty(lhs, None, vars, fn_rets);
                if lt == TypeExpr::F64 {
                    TypeExpr::F64
                } else {
                    infer_local_ty(rhs, None, vars, fn_rets)
                }
            }
        }
        _ => TypeExpr::U64,
    }
}

// ============================================================================
// PART 1: `Channel<MyStruct>` Atomic Zero-Interleaving Packet Lowering
// ============================================================================

/// Lowers `Channel<S>` (where `S` is a user `struct`) into atomic heap-allocated
/// `Ctx` packets sent over `Channel<Ctx>`, ensuring 100% atomic message framing
/// across concurrent MPSC/MPMC threads on LLVM, ARM64 JIT, and x86_64 JIT.
pub fn lower_channel_structs(m: &mut Module) -> usize {
    let mut struct_defs: BTreeMap<String, Vec<(String, TypeExpr)>> = BTreeMap::new();
    for item in &m.items {
        if let Item::Struct(sd) = item {
            if sd.type_params.is_empty() {
                struct_defs.insert(
                    sd.name.clone(),
                    sd.fields
                        .iter()
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
                );
            }
        }
    }
    if struct_defs.is_empty() {
        return 0;
    }

    let mut lowered = 0usize;
    let mut counter = 0usize;

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut chan_structs: BTreeMap<String, String> = BTreeMap::new();
                for p in &mut f.params {
                    if let Some(sname) = channel_struct_name(&p.ty, &struct_defs) {
                        chan_structs.insert(p.name.clone(), sname);
                        p.ty = TypeExpr::Named("Channel<Ctx>".into());
                    }
                }
                if let Some(sname) = channel_struct_name(&f.ret_ty, &struct_defs) {
                    let _ = sname;
                    f.ret_ty = TypeExpr::Named("Channel<Ctx>".into());
                }
                lower_chan_struct_block(
                    &mut f.body,
                    &struct_defs,
                    &mut chan_structs,
                    &mut counter,
                    &mut lowered,
                );
            }
            Item::Test(t) => {
                let mut chan_structs: BTreeMap<String, String> = BTreeMap::new();
                lower_chan_struct_block(
                    &mut t.body,
                    &struct_defs,
                    &mut chan_structs,
                    &mut counter,
                    &mut lowered,
                );
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    let mut chan_structs: BTreeMap<String, String> = BTreeMap::new();
                    for p in &mut mf.params {
                        if let Some(sname) = channel_struct_name(&p.ty, &struct_defs) {
                            chan_structs.insert(p.name.clone(), sname);
                            p.ty = TypeExpr::Named("Channel<Ctx>".into());
                        }
                    }
                    if channel_struct_name(&mf.ret_ty, &struct_defs).is_some() {
                        mf.ret_ty = TypeExpr::Named("Channel<Ctx>".into());
                    }
                    lower_chan_struct_block(
                        &mut mf.body,
                        &struct_defs,
                        &mut chan_structs,
                        &mut counter,
                        &mut lowered,
                    );
                }
            }
            _ => {}
        }
    }
    lowered
}

fn flatten_struct_slots(
    ty: &TypeExpr,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    depth: usize,
) -> usize {
    if depth > 16 {
        return 1;
    }
    match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            flatten_struct_slots(inner, struct_defs, depth + 1)
        }
        TypeExpr::Named(sn) => {
            if let Some(fields) = struct_defs.get(sn) {
                fields
                    .iter()
                    .map(|(_, fty)| flatten_struct_slots(fty, struct_defs, depth + 1))
                    .sum()
            } else {
                1
            }
        }
        _ => 1,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_pack_packet_field(
    pkt_tmp: &str,
    slot_idx: &mut usize,
    expr: Expr,
    ty: &TypeExpr,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    out: &mut Vec<Stmt>,
    sp: Span,
    depth: usize,
) {
    if depth <= 16 {
        let unwrapped = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner.as_ref(),
            other => other,
        };
        if let TypeExpr::Named(sn) = unwrapped {
            if let Some(fields) = struct_defs.get(sn) {
                for (fname, fty) in fields {
                    emit_pack_packet_field(
                        pkt_tmp,
                        slot_idx,
                        Expr::FieldAccess {
                            expr: Box::new(expr.clone()),
                            field: fname.clone(),
                            span: sp,
                        },
                        fty,
                        struct_defs,
                        out,
                        sp,
                        depth + 1,
                    );
                }
                return;
            }
        }
    }
    let idx = *slot_idx;
    *slot_idx += 1;
    out.push(Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: "Ctx".into(),
            method: "set".into(),
            args: vec![
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(pkt_tmp.to_string(), sp),
                    span: sp,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(idx as i128, sp),
                    span: sp,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr,
                    span: sp,
                },
            ],
            span: sp,
        },
        span: sp,
    });
}

fn emit_unpack_packet_field(
    pkt: &str,
    slot_idx: &mut usize,
    ty: &TypeExpr,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    sp: Span,
    depth: usize,
) -> Expr {
    if depth <= 16 {
        let unwrapped = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner.as_ref(),
            other => other,
        };
        if let TypeExpr::Named(sn) = unwrapped {
            if let Some(fields) = struct_defs.get(sn) {
                let mut slit_fields = Vec::with_capacity(fields.len());
                for (fname, fty) in fields {
                    let fexpr =
                        emit_unpack_packet_field(pkt, slot_idx, fty, struct_defs, sp, depth + 1);
                    slit_fields.push((fname.clone(), fexpr));
                }
                return Expr::StructLit {
                    name: sn.clone(),
                    fields: slit_fields,
                    span: sp,
                };
            }
        }
    }
    let idx = *slot_idx;
    *slot_idx += 1;
    let getter = ctx_get_method_for_ty(ty);
    Expr::MethodCall {
        receiver: "Ctx".into(),
        method: getter.into(),
        args: vec![
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::Var(pkt.to_string(), sp),
                span: sp,
            },
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::IntLit(idx as i128, sp),
                span: sp,
            },
        ],
        span: sp,
    }
}

fn channel_struct_name(
    ty: &TypeExpr,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
) -> Option<String> {
    if let TypeExpr::Named(n) = ty {
        if let Some(TypeExpr::Named(inner)) = parse_channel_elem_ty(n) {
            if struct_defs.contains_key(&inner) {
                return Some(inner);
            }
        }
    }
    None
}

fn lower_chan_struct_block(
    blk: &mut Block,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    chan_structs: &mut BTreeMap<String, String>,
    counter: &mut usize,
    lowered: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());

    for mut stmt in orig {
        match &mut stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                span,
            } => {
                // 1. Check `let ch = Channel<Job>.new()` or `let ch: Channel<Job> = Channel.new()`
                let ctor_struct = match value {
                    Expr::MethodCall {
                        receiver, method, ..
                    } if method == "new" => {
                        channel_struct_name(&TypeExpr::Named(receiver.clone()), struct_defs)
                    }
                    _ => None,
                };
                let ann_struct = ty
                    .as_ref()
                    .and_then(|t| channel_struct_name(t, struct_defs));
                if let Some(sname) = ctor_struct.or(ann_struct) {
                    chan_structs.insert(name.clone(), sname);
                    if let Some(t) = ty.as_mut() {
                        *t = TypeExpr::Named("Channel<Ctx>".into());
                    }
                    if let Expr::MethodCall { receiver, .. } = value {
                        *receiver = "Channel<Ctx>".into();
                    }
                    out.push(stmt);
                    continue;
                }

                // 2. Check `let job = ch.recv()` where `ch: Channel<Job>`!
                let recv_chan = match value {
                    Expr::MethodCall {
                        receiver, method, ..
                    } if method == "recv" && chan_structs.contains_key(receiver) => {
                        Some(receiver.clone())
                    }
                    _ => None,
                };
                if let Some(ch_var) = recv_chan {
                    let sname = chan_structs[&ch_var].clone();
                    let sp = *span;
                    *counter += 1;
                    let pkt = format!("__ax_cr_pkt_{}", *counter);
                    out.push(Stmt::Let {
                        mutable: false,
                        name: pkt.clone(),
                        ty: Some(TypeExpr::Named("Ctx".into())),
                        value: Expr::MethodCall {
                            receiver: ch_var,
                            method: "recv".into(),
                            args: Vec::new(),
                            span: sp,
                        },
                        span: sp,
                    });
                    let mut slot_idx = 0usize;
                    let unpacked = emit_unpack_packet_field(
                        &pkt,
                        &mut slot_idx,
                        &TypeExpr::Named(sname.clone()),
                        struct_defs,
                        sp,
                        0,
                    );
                    out.push(Stmt::Let {
                        mutable: *mutable,
                        name: name.clone(),
                        ty: Some(TypeExpr::Named(sname)),
                        value: unpacked,
                        span: sp,
                    });
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: "Ctx".into(),
                            method: "free".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(pkt, sp),
                                span: sp,
                            }],
                            span: sp,
                        },
                        span: sp,
                    });
                    *lowered += 1;
                    continue;
                }
                out.push(stmt);
            }
            Stmt::ExprStmt { expr, span } => {
                // Check discarded `ch.recv();` where `ch: Channel<Job>` so the packet is freed
                // and any owned struct payload is still dropped cleanly!
                let discard_recv = match expr {
                    Expr::MethodCall {
                        receiver, method, ..
                    } if method == "recv" && chan_structs.contains_key(receiver) => {
                        Some(receiver.clone())
                    }
                    _ => None,
                };
                if let Some(ch_var) = discard_recv {
                    let sname = chan_structs[&ch_var].clone();
                    let sp = *span;
                    *counter += 1;
                    let pkt = format!("__ax_cr_pkt_{}", *counter);
                    let tmp_val = format!("__ax_cr_discard_{}", *counter);
                    let mut slot_idx = 0usize;
                    let unpacked = emit_unpack_packet_field(
                        &pkt,
                        &mut slot_idx,
                        &TypeExpr::Named(sname.clone()),
                        struct_defs,
                        sp,
                        0,
                    );
                    let inner_stmts = vec![
                        Stmt::Let {
                            mutable: false,
                            name: pkt.clone(),
                            ty: Some(TypeExpr::Named("Ctx".into())),
                            value: Expr::MethodCall {
                                receiver: ch_var,
                                method: "recv".into(),
                                args: Vec::new(),
                                span: sp,
                            },
                            span: sp,
                        },
                        Stmt::Let {
                            mutable: false,
                            name: tmp_val,
                            ty: Some(TypeExpr::Named(sname)),
                            value: unpacked,
                            span: sp,
                        },
                        Stmt::ExprStmt {
                            expr: Expr::MethodCall {
                                receiver: "Ctx".into(),
                                method: "free".into(),
                                args: vec![CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(pkt, sp),
                                    span: sp,
                                }],
                                span: sp,
                            },
                            span: sp,
                        },
                    ];
                    out.push(Stmt::If {
                        cond: Expr::BoolLit(true, sp),
                        then_blk: Block {
                            stmts: inner_stmts,
                            tail: None,
                            span: sp,
                        },
                        else_blk: None,
                        span: sp,
                    });
                    *lowered += 1;
                    continue;
                }
                // Check `ch.send(job_expr)` where `ch: Channel<Job>`!
                let send_info = match expr {
                    Expr::MethodCall {
                        receiver,
                        method,
                        args,
                        ..
                    } if method == "send"
                        && args.len() == 1
                        && chan_structs.contains_key(receiver) =>
                    {
                        Some((receiver.clone(), args[0].expr.clone()))
                    }
                    _ => None,
                };
                if let Some((ch_var, arg_expr)) = send_info {
                    let sname = chan_structs[&ch_var].clone();
                    let sp = *span;
                    let slot_count =
                        flatten_struct_slots(&TypeExpr::Named(sname.clone()), struct_defs, 0)
                            .max(1);
                    *counter += 1;
                    let val_tmp = format!("__ax_cs_val_{}", *counter);
                    let pkt_tmp = format!("__ax_cs_pkt_{}", *counter);
                    out.push(Stmt::Let {
                        mutable: false,
                        name: val_tmp.clone(),
                        ty: Some(TypeExpr::Named(sname.clone())),
                        value: arg_expr,
                        span: sp,
                    });
                    out.push(Stmt::Let {
                        mutable: false,
                        name: pkt_tmp.clone(),
                        ty: Some(TypeExpr::Named("Ctx".into())),
                        value: Expr::MethodCall {
                            receiver: "Ctx".into(),
                            method: "alloc".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::IntLit(slot_count as i128, sp),
                                span: sp,
                            }],
                            span: sp,
                        },
                        span: sp,
                    });
                    let mut slot_idx = 0usize;
                    emit_pack_packet_field(
                        &pkt_tmp,
                        &mut slot_idx,
                        Expr::Var(val_tmp, sp),
                        &TypeExpr::Named(sname),
                        struct_defs,
                        &mut out,
                        sp,
                        0,
                    );
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: ch_var,
                            method: "send".into(),
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(pkt_tmp, sp),
                                span: sp,
                            }],
                            span: sp,
                        },
                        span: sp,
                    });
                    *lowered += 1;
                    continue;
                }
                out.push(stmt);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                let mut c1 = chan_structs.clone();
                lower_chan_struct_block(then_blk, struct_defs, &mut c1, counter, lowered);
                if let Some(eb) = else_blk {
                    let mut c2 = chan_structs.clone();
                    lower_chan_struct_block(eb, struct_defs, &mut c2, counter, lowered);
                }
                out.push(stmt);
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                let mut cb = chan_structs.clone();
                lower_chan_struct_block(body, struct_defs, &mut cb, counter, lowered);
                out.push(stmt);
            }
            Stmt::Return { value: Some(e), .. } => {
                out.extend(name_received(
                    e,
                    struct_defs,
                    chan_structs,
                    counter,
                    lowered,
                ));
                out.push(stmt);
            }
            _ => out.push(stmt),
        }
    }
    if let Some(tail) = &mut blk.tail {
        out.extend(name_received(
            tail,
            struct_defs,
            chan_structs,
            counter,
            lowered,
        ));
    }
    blk.stmts = out;
}

/// Only a `let` unpacks what a channel of structs gives, so a `recv()` that is a result gets
/// one. Returns its statements.
fn name_received(
    result: &mut Expr,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    chan_structs: &BTreeMap<String, String>,
    counter: &mut usize,
    lowered: &mut usize,
) -> Vec<Stmt> {
    let span = match result {
        Expr::MethodCall {
            receiver,
            method,
            span,
            ..
        } if method == "recv" && chan_structs.contains_key(receiver) => *span,
        _ => return Vec::new(),
    };
    *counter += 1;
    let name = format!("__ax_cr_result_{}", *counter);
    let value = std::mem::replace(result, Expr::Var(name.clone(), span));
    let mut blk = Block {
        stmts: vec![Stmt::Let {
            mutable: false,
            name,
            ty: None,
            value,
            span,
        }],
        tail: None,
        span,
    };
    let mut chan_structs = chan_structs.clone();
    lower_chan_struct_block(&mut blk, struct_defs, &mut chan_structs, counter, lowered);
    blk.stmts
}

// ============================================================================
// PART 2: Real Multi-Threaded Pthread `Stmt::Spawn` Outlining
// ============================================================================

/// Outlines every `Stmt::Spawn` into a real top-level pthread worker function
/// `fn __ax_spawn_worker_K(__ctx: Ctx) -> u64` + `Task.spawn(worker, ctx)`.
/// Returns the number of `spawn` workers outlined.
pub fn outline_spawns(m: &mut Module) -> usize {
    let mut fn_rets: BTreeMap<String, TypeExpr> = BTreeMap::new();
    let mut struct_defs: BTreeMap<String, Vec<(String, TypeExpr)>> = BTreeMap::new();
    let mut table_names: BTreeSet<String> = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                fn_rets.insert(f.name.clone(), f.ret_ty.clone());
            }
            Item::Struct(sd) if sd.type_params.is_empty() => {
                struct_defs.insert(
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
            _ => {}
        }
    }

    let mut workers: Vec<FnDef> = Vec::new();
    let mut counter = 0usize;

    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            let mut vars: BTreeMap<String, TypeExpr> = BTreeMap::new();
            for p in &f.params {
                vars.insert(p.name.clone(), p.ty.clone());
            }
            outline_spawns_in_block(
                &mut f.body,
                &mut vars,
                &fn_rets,
                &struct_defs,
                &table_names,
                &mut workers,
                &mut counter,
            );
        }
    }

    let count = workers.len();
    for w in workers {
        m.items.push(Item::Fn(w));
    }
    count
}

#[allow(clippy::too_many_arguments)]
fn outline_spawns_in_block(
    blk: &mut Block,
    vars: &mut BTreeMap<String, TypeExpr>,
    fn_rets: &BTreeMap<String, TypeExpr>,
    struct_defs: &BTreeMap<String, Vec<(String, TypeExpr)>>,
    table_names: &BTreeSet<String>,
    workers: &mut Vec<FnDef>,
    counter: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());

    for mut stmt in orig {
        match &mut stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let vty = infer_local_ty(value, ty.as_ref(), vars, fn_rets);
                vars.insert(name.clone(), vty);
                out.push(stmt);
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                let mut v1 = vars.clone();
                outline_spawns_in_block(
                    then_blk,
                    &mut v1,
                    fn_rets,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                if let Some(eb) = else_blk {
                    let mut v2 = vars.clone();
                    outline_spawns_in_block(
                        eb,
                        &mut v2,
                        fn_rets,
                        struct_defs,
                        table_names,
                        workers,
                        counter,
                    );
                }
                out.push(stmt);
            }
            Stmt::While { body, .. } | Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                let mut vb = vars.clone();
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    fn_rets,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                out.push(stmt);
            }
            Stmt::ForRange { var, body, .. } | Stmt::ParFor { var, body, .. } => {
                let mut vb = vars.clone();
                vb.insert(var.clone(), TypeExpr::U64);
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    fn_rets,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );
                out.push(stmt);
            }
            Stmt::Spawn { body, span } => {
                let sp = *span;
                // Recursively outline any nested spawns first
                let mut vb = vars.clone();
                outline_spawns_in_block(
                    body,
                    &mut vb,
                    fn_rets,
                    struct_defs,
                    table_names,
                    workers,
                    counter,
                );

                // Collect outer variables actually referenced inside `body`
                let mut free_vars = BTreeSet::new();
                let mut bound_in_body = BTreeSet::new();
                collect_free_vars_block(body, &mut bound_in_body, &mut free_vars);

                let mut captured: Vec<(String, TypeExpr)> = Vec::new();
                for vn in free_vars {
                    if table_names.contains(&vn) {
                        continue;
                    }
                    if let Some(vty) = vars.get(&vn) {
                        captured.push((vn, vty.clone()));
                    }
                }

                // Count total 64-bit capture words (flattening any captured struct fields!)
                let mut total_words = 0usize;
                for (_, ty) in &captured {
                    if let TypeExpr::Named(sn) = ty {
                        if let Some(flds) = struct_defs.get(sn) {
                            total_words += flds.len();
                            continue;
                        }
                    }
                    total_words += 1;
                }

                *counter += 1;
                let wname = format!("__ax_spawn_worker_{}", *counter);
                let ctx_var = format!("__ax_sp_ctx_{}", *counter);

                // Build worker function body: unpack ctx slots -> Ctx.free(__ctx) -> body -> 0
                let mut w_stmts: Vec<Stmt> = Vec::new();
                let mut slot_idx = 0usize;
                for (vn, ty) in &captured {
                    if let TypeExpr::Named(sn) = ty {
                        if let Some(flds) = struct_defs.get(sn) {
                            let mut slit = Vec::with_capacity(flds.len());
                            for (fname, fty) in flds {
                                let getter = ctx_get_method_for_ty(fty);
                                slit.push((
                                    fname.clone(),
                                    Expr::MethodCall {
                                        receiver: "Ctx".into(),
                                        method: getter.into(),
                                        args: vec![
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::Var("__ctx".into(), sp),
                                                span: sp,
                                            },
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::IntLit(slot_idx as i128, sp),
                                                span: sp,
                                            },
                                        ],
                                        span: sp,
                                    },
                                ));
                                slot_idx += 1;
                            }
                            w_stmts.push(Stmt::Let {
                                mutable: true,
                                name: vn.clone(),
                                ty: Some(ty.clone()),
                                value: Expr::StructLit {
                                    name: sn.clone(),
                                    fields: slit,
                                    span: sp,
                                },
                                span: sp,
                            });
                            continue;
                        }
                    }
                    let getter = ctx_get_method_for_ty(ty);
                    w_stmts.push(Stmt::Let {
                        mutable: true,
                        name: vn.clone(),
                        ty: Some(ty.clone()),
                        value: Expr::MethodCall {
                            receiver: "Ctx".into(),
                            method: getter.into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var("__ctx".into(), sp),
                                    span: sp,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::IntLit(slot_idx as i128, sp),
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        span: sp,
                    });
                    slot_idx += 1;
                }
                w_stmts.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: "Ctx".into(),
                        method: "free".into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::Var("__ctx".into(), sp),
                            span: sp,
                        }],
                        span: sp,
                    },
                    span: sp,
                });
                w_stmts.extend(body.stmts.clone());
                if let Some(t) = &body.tail {
                    w_stmts.push(Stmt::ExprStmt {
                        expr: (**t).clone(),
                        span: sp,
                    });
                }

                workers.push(FnDef {
                    name: wname.clone(),
                    type_params: Vec::new(),
                    type_bounds: Vec::new(),
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    is_priv: false,
                    origin_module: None,
                    params: vec![Param {
                        mode: ParamMode::Read,
                        name: "__ctx".into(),
                        ty: TypeExpr::Named("Ctx".into()),
                        span: sp,
                    }],
                    ret_ty: TypeExpr::U64,
                    uses: Vec::new(),
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: w_stmts,
                        tail: Some(Box::new(Expr::IntLit(0, sp))),
                        span: sp,
                    },
                    span: sp,
                });

                // Emit parent-side context pack & `Task.spawn(wname, ctx)`!
                out.push(Stmt::Let {
                    mutable: false,
                    name: ctx_var.clone(),
                    ty: Some(TypeExpr::Named("Ctx".into())),
                    value: Expr::MethodCall {
                        receiver: "Ctx".into(),
                        method: "alloc".into(),
                        args: vec![CallArg {
                            mode: ParamMode::Read,
                            expr: Expr::IntLit(total_words.max(1) as i128, sp),
                            span: sp,
                        }],
                        span: sp,
                    },
                    span: sp,
                });
                let mut p_idx = 0usize;
                for (vn, ty) in &captured {
                    if let TypeExpr::Named(sn) = ty {
                        if let Some(flds) = struct_defs.get(sn) {
                            for (fname, _) in flds {
                                out.push(Stmt::ExprStmt {
                                    expr: Expr::MethodCall {
                                        receiver: "Ctx".into(),
                                        method: "set".into(),
                                        args: vec![
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::Var(ctx_var.clone(), sp),
                                                span: sp,
                                            },
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::IntLit(p_idx as i128, sp),
                                                span: sp,
                                            },
                                            CallArg {
                                                mode: ParamMode::Read,
                                                expr: Expr::FieldAccess {
                                                    expr: Box::new(Expr::Var(vn.clone(), sp)),
                                                    field: fname.clone(),
                                                    span: sp,
                                                },
                                                span: sp,
                                            },
                                        ],
                                        span: sp,
                                    },
                                    span: sp,
                                });
                                p_idx += 1;
                            }
                            continue;
                        }
                    }
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: "Ctx".into(),
                            method: "set".into(),
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(ctx_var.clone(), sp),
                                    span: sp,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::IntLit(p_idx as i128, sp),
                                    span: sp,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: Expr::Var(vn.clone(), sp),
                                    span: sp,
                                },
                            ],
                            span: sp,
                        },
                        span: sp,
                    });
                    p_idx += 1;
                }
                out.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver: "Task".into(),
                        method: "spawn".into(),
                        args: vec![
                            CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(wname, sp),
                                span: sp,
                            },
                            CallArg {
                                mode: ParamMode::Read,
                                expr: Expr::Var(ctx_var, sp),
                                span: sp,
                            },
                        ],
                        span: sp,
                    },
                    span: sp,
                });
            }
            _ => out.push(stmt),
        }
    }

    blk.stmts = out;
}

fn collect_free_vars_block(blk: &Block, bound: &mut BTreeSet<String>, free: &mut BTreeSet<String>) {
    let mut local_bound = bound.clone();
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                collect_free_vars_expr(value, &local_bound, free);
                local_bound.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                        if !local_bound.contains(v) {
                            free.insert(v.clone());
                        }
                    }
                    LValue::Index { base, index, .. } => {
                        if !local_bound.contains(base) {
                            free.insert(base.clone());
                        }
                        collect_free_vars_expr(index, &local_bound, free);
                    }
                    LValue::TableField { key, .. } => {
                        collect_free_vars_expr(key, &local_bound, free);
                    }
                }
                collect_free_vars_expr(value, &local_bound, free);
            }
            Stmt::ExprStmt { expr, .. } => collect_free_vars_expr(expr, &local_bound, free),
            Stmt::Return { value: Some(v), .. } => collect_free_vars_expr(v, &local_bound, free),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_free_vars_expr(cond, &local_bound, free);
                collect_free_vars_block(then_blk, &mut local_bound.clone(), free);
                if let Some(eb) = else_blk {
                    collect_free_vars_block(eb, &mut local_bound.clone(), free);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_free_vars_expr(cond, &local_bound, free);
                collect_free_vars_block(body, &mut local_bound.clone(), free);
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
                collect_free_vars_expr(start, &local_bound, free);
                collect_free_vars_expr(end, &local_bound, free);
                let mut lb = local_bound.clone();
                lb.insert(var.clone());
                collect_free_vars_block(body, &mut lb, free);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                collect_free_vars_expr(iter, &local_bound, free);
                let mut lb = local_bound.clone();
                lb.insert(var.clone());
                collect_free_vars_block(body, &mut lb, free);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_free_vars_block(body, &mut local_bound.clone(), free);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_free_vars_expr(t, &local_bound, free);
    }
}

fn collect_free_vars_expr(e: &Expr, bound: &BTreeSet<String>, free: &mut BTreeSet<String>) {
    match e {
        Expr::Var(v, _) => {
            if !bound.contains(v) {
                free.insert(v.clone());
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            let is_builtin = matches!(
                receiver.as_str(),
                "Vec"
                    | "Map"
                    | "StrMap"
                    | "Channel"
                    | "Tensor"
                    | "Str"
                    | "Fs"
                    | "Net"
                    | "Gpu"
                    | "Arena"
                    | "Mem"
                    | "Console"
                    | "Ctx"
                    | "Task"
            ) || receiver.starts_with("Vec<")
                || receiver.starts_with("Map<")
                || receiver.starts_with("Channel<");
            if !is_builtin && !bound.contains(receiver) {
                free.insert(receiver.clone());
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, free);
            collect_free_vars_expr(rhs, bound, free);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. } => collect_free_vars_expr(x, bound, free),
        Expr::TableIndex { table, key, .. } => {
            if !bound.contains(table) {
                free.insert(table.clone());
            }
            collect_free_vars_expr(key, bound, free);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_free_vars_expr(v, bound, free);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_free_vars_expr(ex, bound, free);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(then_blk, &mut bound.clone(), free);
            collect_free_vars_block(else_blk, &mut bound.clone(), free);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_free_vars_expr(scrutinee, bound, free);
            for a in arms {
                let mut ab = bound.clone();
                match &a.pattern {
                    Pattern::Bind(n) => {
                        ab.insert(n.clone());
                    }
                    Pattern::Variant { bind: Some(n), .. } => {
                        ab.insert(n.clone());
                    }
                    _ => {}
                }
                if let Some(g) = &a.guard {
                    collect_free_vars_expr(g, &ab, free);
                }
                collect_free_vars_expr(&a.body, &ab, free);
            }
        }
        _ => {}
    }
}
