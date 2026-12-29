//! Pure-SSA SIMD reduction loop recognizer (`src/opt/ssa/simd.rs`).
//!
//! Recognizes NEON / SSE2 vectorizable reduction loops directly on lowered `SsaFn`
//! with ZERO AST inspection, feeding both ARM64 and x86_64 Full-SSA emitters uniformly:
//!   - Case B (`VecStream`): `for i in start..end { acc op= v[i] }` over `Vec` / `Vec<f64>`
//!   - Case A (`PureCompute`): `for i in start..end { acc op= pure_expr(i) }`

use super::*;

#[derive(Debug, Clone)]
pub enum SsaSimdKind {
    /// Direct contiguous `AxVec` memory streaming (`LDP Q2, Q3` / `MOVDQU XMM2/XMM3`).
    VecStream {
        vec_val: ValueId,
        vec_slot: Option<ValueId>,
        checked: bool,
    },
    /// 4x-unrolled pure scalar lane compute (`lane_insts` are indices into `body_bb.insts`).
    PureCompute {
        lane_insts: Vec<usize>,
        rhs_val: ValueId,
    },
}

#[derive(Debug, Clone)]
pub struct SsaSimdLoop {
    pub cond_bb: BlockId,
    pub body_bb: BlockId,
    pub end_bb: BlockId,
    pub iv_slot: ValueId,
    pub end_val: ValueId,
    pub acc_slot: ValueId,
    /// 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub
    pub rop: u8,
    pub signed: bool,
    pub kind: SsaSimdKind,
}

/// Conservative O(AST) pre-filter: returns `true` iff `f` contains a straight-line
/// single-block `for`/`while` loop that could match `detect_ssa_simd_loops`.
/// Allows ARM64/x86_64 backends to skip `lower_full` completely on non-SIMD SSA-Direct functions.
pub(crate) fn fn_may_have_simd_loop(f: &FnDef) -> bool {
    block_may_have_simd_loop(&f.body)
}

fn block_may_have_simd_loop(blk: &Block) -> bool {
    for st in &blk.stmts {
        match st {
            Stmt::ForRange { body, .. } | Stmt::While { body, .. } => {
                if is_straight_line_accum_body(body) || block_may_have_simd_loop(body) {
                    return true;
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                if block_may_have_simd_loop(then_blk)
                    || else_blk.as_ref().is_some_and(block_may_have_simd_loop)
                {
                    return true;
                }
            }
            Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. }
                if block_may_have_simd_loop(body) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn is_straight_line_accum_body(body: &Block) -> bool {
    let mut assigns = 0usize;
    for st in &body.stmts {
        match st {
            Stmt::Assign { .. } => assigns += 1,
            Stmt::Let { .. } | Stmt::ExprStmt { .. } => {}
            Stmt::If { .. }
            | Stmt::While { .. }
            | Stmt::ForRange { .. }
            | Stmt::ForIn { .. }
            | Stmt::ParFor { .. }
            | Stmt::Parallel { .. }
            | Stmt::Spawn { .. }
            | Stmt::Arena { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. } => return false,
        }
    }
    assigns >= 1
}

/// Fast O(AST) check for direct self-recursion (`callee == f.name`).
pub(crate) fn fn_has_direct_self_call(f: &FnDef) -> bool {
    block_calls_fn(&f.body, &f.name)
}

fn block_calls_fn(blk: &Block, name: &str) -> bool {
    blk.stmts.iter().any(|s| stmt_calls_fn(s, name))
        || blk.tail.as_deref().is_some_and(|e| expr_calls_fn(e, name))
}

fn stmt_calls_fn(st: &Stmt, name: &str) -> bool {
    match st {
        Stmt::Let { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::ExprStmt { expr: value, .. } => expr_calls_fn(value, name),
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
            value.as_ref().is_some_and(|e| expr_calls_fn(e, name))
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_calls_fn(cond, name)
                || block_calls_fn(then_blk, name)
                || else_blk.as_ref().is_some_and(|b| block_calls_fn(b, name))
        }
        Stmt::While { cond, body, .. } => expr_calls_fn(cond, name) || block_calls_fn(body, name),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => expr_calls_fn(start, name) || expr_calls_fn(end, name) || block_calls_fn(body, name),
        Stmt::ForIn { iter, body, .. } => expr_calls_fn(iter, name) || block_calls_fn(body, name),
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            block_calls_fn(body, name)
        }
    }
}

fn expr_calls_fn(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Call { callee, args, .. } => {
            callee == name || args.iter().any(|a| expr_calls_fn(&a.expr, name))
        }
        Expr::MethodCall { args, .. } => args.iter().any(|a| expr_calls_fn(&a.expr, name)),
        Expr::MethodCallExpr { receiver, args, .. } => {
            expr_calls_fn(receiver, name) || args.iter().any(|a| expr_calls_fn(&a.expr, name))
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Old(expr, _) => expr_calls_fn(expr, name),
        Expr::Binary { lhs, rhs, .. } => expr_calls_fn(lhs, name) || expr_calls_fn(rhs, name),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().any(|(_, v)| expr_calls_fn(v, name))
        }
        Expr::VecLit { elems, .. } => elems.iter().any(|el| expr_calls_fn(el, name)),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_calls_fn(cond, name)
                || block_calls_fn(then_blk, name)
                || block_calls_fn(else_blk, name)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_calls_fn(scrutinee, name)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(|g| expr_calls_fn(g, name))
                        || expr_calls_fn(&a.body, name)
                })
        }
        Expr::Handle { body, arms, .. } => {
            expr_calls_fn(body, name) || arms.iter().any(|a| expr_calls_fn(&a.body, name))
        }
        Expr::Closure { body, .. } => expr_calls_fn(body, name),
        Expr::TierRpc { body, .. } => block_calls_fn(body, name),
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => expr_calls_fn(ex, name),
            FormatPart::Lit(_) => false,
        }),
        _ => false,
    }
}

/// Detect all NEON/SSE2 vectorizable reduction loops directly on a lowered `SsaFn`.
pub fn detect_ssa_simd_loops(ssa: &SsaFn, jit_mode: bool) -> HashMap<BlockId, SsaSimdLoop> {
    let mut alloca_ids: BTreeSet<ValueId> = BTreeSet::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if matches!(inst.op, SsaOp::Alloca(_)) {
                alloca_ids.insert(inst.id);
            }
        }
    }
    let mut out = HashMap::new();
    for bb in &ssa.blocks {
        if let Some(info) = match_simd_loop(ssa, bb.id, jit_mode, &alloca_ids) {
            out.insert(bb.id, info);
        }
    }
    out
}

fn match_simd_loop(
    ssa: &SsaFn,
    cond_bb: BlockId,
    jit_mode: bool,
    alloca_ids: &BTreeSet<ValueId>,
) -> Option<SsaSimdLoop> {
    let cblk = ssa.blocks.get(cond_bb)?;
    if !cblk.phis.is_empty() || cblk.insts.len() != 2 {
        return None;
    }
    let SsaOp::Load {
        ptr: iv_slot,
        ty: ref iv_ty,
    } = cblk.insts[0].op
    else {
        return None;
    };
    if !alloca_ids.contains(&iv_slot) {
        return None;
    }
    let cur_val = cblk.insts[0].id;
    let SsaOp::BinOp {
        op: BinOp::Lt,
        lhs,
        rhs: end_val,
    } = cblk.insts[1].op
    else {
        return None;
    };
    if lhs != cur_val {
        return None;
    }
    let cmp_val = cblk.insts[1].id;
    let Terminator::Branch {
        cond,
        then_bb: body_bb,
        else_bb: end_bb,
    } = cblk.term
    else {
        return None;
    };
    if cond != cmp_val || body_bb == cond_bb || end_bb == cond_bb || end_bb == body_bb {
        return None;
    }

    let signed = matches!(iv_ty, TypeExpr::I64);
    let bblk = ssa.blocks.get(body_bb)?;
    if !bblk.phis.is_empty() || bblk.term != Terminator::Jump(cond_bb) || bblk.insts.len() < 7 {
        return None;
    }

    // Verify trailing induction-variable increment:
    //   cur2 = Load(iv_slot)
    //   one  = ConstInt(1)
    //   next = BinOp(Add, cur2, one)
    //   Store(iv_slot, next)
    let n = bblk.insts.len();
    let inc_start = n - 4;
    let cur2_id = match bblk.insts[inc_start].op {
        SsaOp::Load { ptr, .. } if ptr == iv_slot => bblk.insts[inc_start].id,
        _ => return None,
    };
    let one_id = match bblk.insts[inc_start + 1].op {
        SsaOp::ConstInt(1) => bblk.insts[inc_start + 1].id,
        _ => return None,
    };
    let next_id = match bblk.insts[inc_start + 2].op {
        SsaOp::BinOp {
            op: BinOp::Add | BinOp::WrapAdd,
            lhs,
            rhs,
        } if (lhs == cur2_id && rhs == one_id) || (lhs == one_id && rhs == cur2_id) => {
            bblk.insts[inc_start + 2].id
        }
        _ => return None,
    };
    match bblk.insts[inc_start + 3].op {
        SsaOp::Store { ptr, val } if ptr == iv_slot && val == next_id => {}
        _ => return None,
    }

    // Verify `end_val` is loop-invariant (not defined in cond_bb or body_bb).
    if cblk.insts.iter().any(|i| i.id == end_val) || bblk.insts.iter().any(|i| i.id == end_val) {
        return None;
    }

    // Body prefix before IV increment must end with `Store(acc_slot, acc_new)` and have no other stores.
    let prefix = &bblk.insts[..inc_start];
    if prefix.len() < 3 {
        return None;
    }
    let store_idx = prefix.len() - 1;
    let SsaOp::Store {
        ptr: acc_slot,
        val: acc_new,
    } = prefix[store_idx].op
    else {
        return None;
    };
    if acc_slot == iv_slot || !alloca_ids.contains(&acc_slot) {
        return None;
    }
    if prefix[..store_idx]
        .iter()
        .any(|i| matches!(i.op, SsaOp::Store { .. }))
    {
        return None;
    }

    // Map ValueId -> index within `prefix`
    let mut def_idx: HashMap<ValueId, usize> = HashMap::with_capacity(prefix.len());
    for (idx, inst) in prefix.iter().enumerate() {
        def_idx.insert(inst.id, idx);
    }

    let mut acc_new_idx = *def_idx.get(&acc_new)?;
    let mut excluded: BTreeSet<usize> = BTreeSet::new();
    excluded.insert(store_idx);
    // Unwrap trailing Coerce/Copy on acc_new if present
    while let SsaOp::Coerce { val, .. } | SsaOp::Copy(val) = prefix[acc_new_idx].op {
        excluded.insert(acc_new_idx);
        acc_new_idx = *def_idx.get(&val)?;
    }

    let acc_inst = &prefix[acc_new_idx];
    // Strict IEEE-754 floating-point addition/subtraction is non-associative; restrict
    // SIMD lane reassociation to exact 64-bit integer reductions (`U64`/`I64`).
    let acc_is_float = match &acc_inst.ty {
        SsaType::U64 | SsaType::I64 => false,
        _ => return None,
    };
    let SsaOp::BinOp { op, lhs, rhs } = acc_inst.op else {
        return None;
    };
    excluded.insert(acc_new_idx);

    let is_acc_load = |v: ValueId| -> Option<usize> {
        let &idx = def_idx.get(&v)?;
        match prefix[idx].op {
            SsaOp::Load { ptr, .. } if ptr == acc_slot => Some(idx),
            _ => None,
        }
    };

    let (rop, acc_load_idx, raw_rhs) = match op {
        BinOp::Add | BinOp::WrapAdd => {
            if let Some(li) = is_acc_load(lhs) {
                (if acc_is_float { 3 } else { 0 }, li, rhs)
            } else {
                let ri = is_acc_load(rhs)?;
                (if acc_is_float { 3 } else { 0 }, ri, lhs)
            }
        }
        BinOp::Sub | BinOp::WrapSub => {
            let li = is_acc_load(lhs)?;
            (if acc_is_float { 4 } else { 1 }, li, rhs)
        }
        BinOp::BitXor if !acc_is_float => {
            if let Some(li) = is_acc_load(lhs) {
                (2, li, rhs)
            } else {
                let ri = is_acc_load(rhs)?;
                (2, ri, lhs)
            }
        }
        _ => return None,
    };
    excluded.insert(acc_load_idx);

    // Unwrap pure Coerce/Copy around `raw_rhs` only if needed for VecStream inspection.
    let mut rhs_val = raw_rhs;
    // Check Case B: Vec / Vec<f64> direct contiguous stream
    if jit_mode {
        if let Some(kind) = try_match_vec_stream(
            prefix,
            &def_idx,
            &excluded,
            rhs_val,
            iv_slot,
            acc_slot,
            acc_is_float,
            alloca_ids,
        ) {
            return Some(SsaSimdLoop {
                cond_bb,
                body_bb,
                end_bb,
                iv_slot,
                end_val,
                acc_slot,
                rop,
                signed,
                kind,
            });
        }
    }

    // Check Case A: Pure scalar 4x-unrolled lane compute
    let mut lane_insts = Vec::new();
    let mut has_non_trivial = false;
    for (idx, inst) in prefix.iter().enumerate() {
        if excluded.contains(&idx) {
            continue;
        }
        match &inst.op {
            SsaOp::Load { ptr, ty } => {
                if *ptr == acc_slot {
                    return None;
                }
                if !matches!(
                    ty,
                    TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                ) {
                    return None;
                }
            }
            SsaOp::ConstInt(_) | SsaOp::ConstFloat(_) | SsaOp::ConstBool(_) => {}
            SsaOp::BinOp { op: bop, .. } => {
                if matches!(bop, BinOp::Div | BinOp::Mod) {
                    return None;
                }
                has_non_trivial = true;
            }
            SsaOp::UnaryOp { .. } => {
                has_non_trivial = true;
            }
            SsaOp::Coerce { .. }
            | SsaOp::Copy(_)
            | SsaOp::IntToBool(_)
            | SsaOp::BoxI64(_)
            | SsaOp::UnboxI64 { .. } => {}
            _ => return None,
        }
        lane_insts.push(idx);
    }

    if !has_non_trivial {
        return None;
    }
    let rhs_is_float = def_idx
        .get(&rhs_val)
        .map(|&i| prefix[i].ty == SsaType::F64)
        .unwrap_or(false);
    if rhs_is_float != acc_is_float {
        return None;
    }
    if let Some(&ri) = def_idx.get(&rhs_val) {
        if !lane_insts.contains(&ri) {
            return None;
        }
    } else {
        // rhs_val must come from lane computation
        return None;
    }
    let _ = &mut rhs_val;

    Some(SsaSimdLoop {
        cond_bb,
        body_bb,
        end_bb,
        iv_slot,
        end_val,
        acc_slot,
        rop,
        signed,
        kind: SsaSimdKind::PureCompute {
            lane_insts,
            rhs_val,
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn try_match_vec_stream(
    prefix: &[SsaInst],
    def_idx: &HashMap<ValueId, usize>,
    excluded: &BTreeSet<usize>,
    rhs_val: ValueId,
    iv_slot: ValueId,
    acc_slot: ValueId,
    acc_is_float: bool,
    alloca_ids: &BTreeSet<ValueId>,
) -> Option<SsaSimdKind> {
    let mut used: BTreeSet<usize> = excluded.clone();
    let mut cur = rhs_val;

    // Peel optional Coerce / UnboxI64(F64) wrapper
    let mut unboxed_f64 = false;
    loop {
        let &idx = def_idx.get(&cur)?;
        match &prefix[idx].op {
            SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                used.insert(idx);
                cur = *val;
            }
            SsaOp::UnboxI64 {
                val,
                to_ty: TypeExpr::F64,
            } if acc_is_float => {
                used.insert(idx);
                unboxed_f64 = true;
                cur = *val;
            }
            _ => break,
        }
    }
    if acc_is_float && !unboxed_f64 {
        return None;
    }

    let &vg_idx = def_idx.get(&cur)?;
    let SsaOp::VecGet {
        vec_val,
        idx: elem_idx,
        unchecked,
        ..
    } = prefix[vg_idx].op
    else {
        return None;
    };
    used.insert(vg_idx);

    // `elem_idx` must be a direct load of `iv_slot` (optionally coerced).
    let mut iv_cur = elem_idx;
    loop {
        let &iidx = def_idx.get(&iv_cur)?;
        match &prefix[iidx].op {
            SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                used.insert(iidx);
                iv_cur = *val;
            }
            SsaOp::Load { ptr, .. } if *ptr == iv_slot => {
                used.insert(iidx);
                break;
            }
            _ => return None,
        }
    }

    // `vec_val` must either be defined outside `body_bb` or be a load from an invariant slot.
    let vec_slot = if let Some(&vidx) = def_idx.get(&vec_val) {
        match &prefix[vidx].op {
            SsaOp::Load { ptr, .. }
                if *ptr != iv_slot && *ptr != acc_slot && alloca_ids.contains(ptr) =>
            {
                used.insert(vidx);
                Some(*ptr)
            }
            _ => return None,
        }
    } else {
        None
    };

    // No other side-effecting or unaccounted instructions in `prefix`.
    if used.len() != prefix.len() {
        return None;
    }

    Some(SsaSimdKind::VecStream {
        vec_val,
        vec_slot,
        checked: !unchecked,
    })
}
