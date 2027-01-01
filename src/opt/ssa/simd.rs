//! Pure-SSA SIMD reduction loop recognizer (`src/opt/ssa/simd.rs`).
//!
//! Recognizes NEON / SSE2 vectorizable reduction loops directly on lowered `SsaFn`
//! with ZERO AST inspection, feeding both ARM64 and x86_64 Full-SSA emitters uniformly:
//!   - Case B (`VecStream`): `for i in start..end { acc op= v[i] }` over `Vec` / `Vec<f64>`
//!   - Case A (`PureCompute`): `for i in start..end { acc op= pure_expr(i) }`

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecSimdOp {
    Add,
    Sub,
    Mul,
    BitXor,
    BitAnd,
    BitOr,
}

impl VecSimdOp {
    /// ABI of axiom_vec_map_reduce in axiom_core.c.
    pub(crate) fn map_reduce_flags(self, a: bool, b: bool, sl: &SsaSimdLoop) -> u8 {
        let map = match self {
            Self::BitXor => 0,
            Self::BitAnd => 1,
            Self::BitOr => 2,
            Self::Add => 3,
            Self::Sub => 4,
            Self::Mul => unreachable!(),
        };
        map | (sl.rop << 3)
            | (u8::from(sl.checked_arithmetic) << 5)
            | (u8::from(a) << 6)
            | (u8::from(b) << 7)
    }

    /// ABI of axiom_checked_map_range. Keep the mask in sync with axiom_core.c.
    pub(crate) fn checked_map_flags(self, a: bool, b: bool, dst: bool, b_first: bool) -> u8 {
        debug_assert!(matches!(self, Self::Add | Self::Sub));
        let flags = [self == Self::Sub, a, b, dst, b_first];
        (flags.iter().rev()).fold(0, |bits, flag| bits << 1 | u8::from(*flag))
    }
}

#[derive(Debug, Clone)]
pub enum SsaSimdKind {
    /// Direct contiguous `AxVec` memory streaming reduction (`LDP Q2, Q3` / `MOVDQU XMM2/XMM3`).
    VecStream {
        vec_val: ValueId,
        vec_slot: Option<ValueId>,
        checked: bool,
    },
    /// Two contiguous u64 reads, a non-trapping map and an integer reduction.
    VecMapReduce {
        a_vec: ValueId,
        a_slot: Option<ValueId>,
        b_vec: ValueId,
        b_slot: Option<ValueId>,
        checked_a: bool,
        checked_b: bool,
        op: VecSimdOp,
    },
    /// 4x-unrolled pure scalar lane reduction (`lane_insts` are indices into `body_bb.insts`).
    PureCompute {
        lane_insts: Vec<usize>,
        rhs_val: ValueId,
    },
    /// Element-wise vector writeback: `for i in start..end { dst[i] = a[i] op b[i]; }`
    /// (128-bit NEON/SSE2, 4x 64-bit elements/iter; strict IEEE-754 exact for `f64`).
    VecMap2 {
        dst_vec: ValueId,
        dst_slot: Option<ValueId>,
        a_vec: ValueId,
        a_slot: Option<ValueId>,
        b_vec: ValueId,
        b_slot: Option<ValueId>,
        op: VecSimdOp,
        is_f64: bool,
        checked_dst: bool,
        checked_a: bool,
        checked_b: bool,
        /// The loop reads `b[i]` before `a[i]`, as in `a[i] += b[i]`.
        b_first: bool,
    },
    /// SoA / AXPY fused element-wise stream: `for i in start..end { dst[i] = y[i] +/- x[i] * s; }`
    /// Directly vectorizes `Vec<Struct>` SoA column updates like `pts[i].x = pts[i].x + pts[i].vx * dt`!
    VecAxpy {
        dst_vec: ValueId,
        dst_slot: Option<ValueId>,
        y_vec: ValueId,
        y_slot: Option<ValueId>,
        x_vec: ValueId,
        x_slot: Option<ValueId>,
        scalar_val: ValueId,
        scalar_slot: Option<ValueId>,
        scalar_const: Option<u64>,
        is_sub: bool,
        checked_dst: bool,
        checked_y: bool,
        checked_x: bool,
    },
    /// Strict IEEE-754 bit-exact SoA AXPY reduction: `for i in start..end { acc +/-= y[i] +/- x[i] * s; }`
    /// Vectorizes the lane-wise `y[i] +/- x[i] * s` with 128-bit NEON/SSE2 and accumulates into `acc`
    /// in strict left-to-right element order (zero ULP drift vs scalar).
    VecAxpyReduce {
        y_vec: ValueId,
        y_slot: Option<ValueId>,
        x_vec: ValueId,
        x_slot: Option<ValueId>,
        scalar_val: ValueId,
        scalar_slot: Option<ValueId>,
        scalar_const: Option<u64>,
        is_sub: bool,
        checked_y: bool,
        checked_x: bool,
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
    pub checked_arithmetic: bool,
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
    let mut writes = 0usize;
    for st in &body.stmts {
        match st {
            Stmt::Assign { .. } => writes += 1,
            Stmt::ExprStmt {
                expr: Expr::MethodCall { method, .. },
                ..
            } if matches!(method.as_str(), "set" | "set_unchecked") => writes += 1,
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
            | Stmt::Fail { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => return false,
        }
    }
    writes >= 1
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
        Stmt::Break(_) | Stmt::Continue(_) => false,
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
pub fn detect_ssa_simd_loops(ssa: &SsaFn, jit_mode: bool) -> BTreeMap<BlockId, SsaSimdLoop> {
    let mut slots = None;
    let mut out = BTreeMap::new();
    for bb in &ssa.blocks {
        if bb.insts.len() != 2
            || !bb.phis.is_empty()
            || !matches!(bb.term, Terminator::Branch { .. })
        {
            continue;
        }
        if let Some(info) = match_simd_loop(ssa, bb, jit_mode, &mut slots) {
            out.insert(bb.id, info);
        }
    }
    out
}

fn match_simd_loop(
    ssa: &SsaFn,
    cblk: &BasicBlock,
    jit_mode: bool,
    slots: &mut Option<BTreeSet<ValueId>>,
) -> Option<SsaSimdLoop> {
    let cond_bb = cblk.id;
    let SsaOp::Load {
        ptr: iv_slot,
        ty: ref iv_ty,
    } = cblk.insts[0].op
    else {
        return None;
    };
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
    // `i += 1` has the constant before the load.
    let n = bblk.insts.len();
    let inc_start = n - 4;
    let (cur2, one) = match bblk.insts[inc_start].op {
        SsaOp::ConstInt(1) => (inc_start + 1, inc_start),
        _ => (inc_start, inc_start + 1),
    };
    let cur2_id = match bblk.insts[cur2].op {
        SsaOp::Load { ptr, .. } if ptr == iv_slot => bblk.insts[cur2].id,
        _ => return None,
    };
    let one_id = match bblk.insts[one].op {
        SsaOp::ConstInt(1) => bblk.insts[one].id,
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

    // Body prefix before IV increment:
    //   Case C (JIT): Element-wise vector writeback (`VecMap2` / `VecAxpy` / SoA column loops)
    //   Case A/B: Scalar or `VecStream` reduction ending with `Store(acc_slot, acc_new)`
    let prefix = &bblk.insts[..inc_start];
    // A checked u64 map or stream has an ordered/widened kernel. All
    // other unproven arithmetic must keep its original scalar order.
    let mut checked_arithmetic = false;
    for inst in prefix {
        if inst.may_overflow() {
            if checked_arithmetic
                || inst.ty != SsaType::U64
                || !matches!(
                    inst.op,
                    SsaOp::BinOp {
                        op: BinOp::Add | BinOp::Sub,
                        ..
                    }
                )
            {
                return None;
            }
            checked_arithmetic = true;
        }
    }
    if prefix.len() < 3 {
        return None;
    }

    // Ordinary branches can also have a two-instruction header. Only
    // index the function after a backedge and unit increment have matched.
    let alloca_ids = slots.get_or_insert_with(|| {
        ssa.blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter(|i| matches!(i.op, SsaOp::Alloca(_)))
            .map(|i| i.id)
            .collect()
    });
    if !alloca_ids.contains(&iv_slot) {
        return None;
    }

    // Map ValueId -> index within `prefix`
    let mut def_idx: HashMap<ValueId, usize> = HashMap::with_capacity(prefix.len());
    for (idx, inst) in prefix.iter().enumerate() {
        def_idx.insert(inst.id, idx);
    }

    if jit_mode && let Some(kind) = try_match_vec_writeback(prefix, &def_idx, iv_slot, alloca_ids) {
        return Some(SsaSimdLoop {
            cond_bb,
            body_bb,
            end_bb,
            iv_slot,
            end_val,
            acc_slot: iv_slot,
            rop: 0,
            signed,
            checked_arithmetic,
            kind,
        });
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
    // lane-reassociating reductions (`VecStream`/`PureCompute`) to exact 64-bit integers (`U64`/`I64`),
    // while allowing strict left-to-right IEEE-754 `VecAxpyReduce` for `F64`.
    let acc_is_float = match &acc_inst.ty {
        SsaType::U64 | SsaType::I64 => false,
        SsaType::F64 if jit_mode => true,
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
    // Strict IEEE-754 `F64` reduction: ONLY allow bit-exact left-to-right `VecAxpyReduce`!
    if acc_is_float {
        if jit_mode
            && matches!(rop, 3 | 4)
            && let Some(kind) = try_match_vec_axpy_reduce(
                prefix, &def_idx, &excluded, rhs_val, iv_slot, acc_slot, alloca_ids,
            )
        {
            return Some(SsaSimdLoop {
                cond_bb,
                body_bb,
                end_bb,
                iv_slot,
                end_val,
                acc_slot,
                rop,
                signed,
                checked_arithmetic: false,
                kind,
            });
        }
        return None;
    }
    // Check Case B: Vec direct contiguous stream (integer reductions)
    if jit_mode
        && let Some(kind) = try_match_vec_stream(
            prefix,
            &def_idx,
            &excluded,
            rhs_val,
            iv_slot,
            acc_slot,
            acc_is_float,
            alloca_ids,
        )
        .or_else(|| {
            // Leave wrapping sums and XOR folds eligible for SSA promotion.
            // The inline NEON/SSE2 pair kernels need the resulting loop phis.
            if acc_inst.ty != SsaType::U64 || matches!(op, BinOp::WrapAdd | BinOp::BitXor) {
                return None;
            }
            super::fusion::match_map_reduce(
                prefix, &def_idx, &excluded, rhs_val, iv_slot, acc_slot, alloca_ids,
            )
        })
    {
        return Some(SsaSimdLoop {
            cond_bb,
            body_bb,
            end_bb,
            iv_slot,
            end_val,
            acc_slot,
            rop,
            signed,
            checked_arithmetic,
            kind,
        });
    }

    if checked_arithmetic {
        return None;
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
        checked_arithmetic: false,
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

    // `vec_val` must either be defined outside `body_bb` or be a load from an invariant slot
    // (either a local `Alloca` or an indirect `mut` parameter pointer).
    let vec_slot = if let Some(&vidx) = def_idx.get(&vec_val) {
        match &prefix[vidx].op {
            SsaOp::Load { ptr, .. }
                if *ptr != iv_slot
                    && *ptr != acc_slot
                    && (alloca_ids.contains(ptr) || !def_idx.contains_key(ptr)) =>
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

/// Match strict IEEE-754 bit-exact SoA AXPY reduction:
///   `acc +/-= y[i] +/- x[i] * scalar` (or `x[i] * scalar + y[i]`)
/// where `y` and `x` are `Vec<f64>` columns and `scalar` is loop-invariant or a `ConstFloat`.
#[allow(clippy::too_many_arguments)]
fn try_match_vec_axpy_reduce(
    prefix: &[SsaInst],
    def_idx: &HashMap<ValueId, usize>,
    excluded: &BTreeSet<usize>,
    rhs_val: ValueId,
    iv_slot: ValueId,
    acc_slot: ValueId,
    alloca_ids: &BTreeSet<ValueId>,
) -> Option<SsaSimdKind> {
    let mut used: BTreeSet<usize> = excluded.clone();
    let mut cur = rhs_val;
    loop {
        let &idx = def_idx.get(&cur)?;
        match &prefix[idx].op {
            SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                used.insert(idx);
                cur = *val;
            }
            _ => break,
        }
    }
    let &top_idx = def_idx.get(&cur)?;
    let SsaOp::BinOp {
        op: top_op,
        lhs: top_lhs,
        rhs: top_rhs,
    } = prefix[top_idx].op
    else {
        return None;
    };
    if !matches!(top_op, BinOp::Add | BinOp::Sub) {
        return None;
    }
    used.insert(top_idx);

    let match_iv = |mut v: ValueId, u: &mut BTreeSet<usize>| -> Option<()> {
        loop {
            let &idx = def_idx.get(&v)?;
            match &prefix[idx].op {
                SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                    u.insert(idx);
                    v = *val;
                }
                SsaOp::Load { ptr, .. } if *ptr == iv_slot => {
                    u.insert(idx);
                    return Some(());
                }
                _ => return None,
            }
        }
    };

    let match_invariant_handle =
        |v: ValueId, u: &mut BTreeSet<usize>| -> Option<(ValueId, Option<ValueId>)> {
            if let Some(&vidx) = def_idx.get(&v) {
                match &prefix[vidx].op {
                    SsaOp::Load { ptr, .. }
                        if *ptr != iv_slot
                            && *ptr != acc_slot
                            && (alloca_ids.contains(ptr) || !def_idx.contains_key(ptr)) =>
                    {
                        u.insert(vidx);
                        Some((v, Some(*ptr)))
                    }
                    _ => None,
                }
            } else {
                Some((v, None))
            }
        };

    let match_f64_vec_get =
        |mut v: ValueId, u: &mut BTreeSet<usize>| -> Option<(ValueId, Option<ValueId>, bool)> {
            let mut unboxed = false;
            loop {
                let &idx = def_idx.get(&v)?;
                match &prefix[idx].op {
                    SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                        u.insert(idx);
                        v = *val;
                    }
                    SsaOp::UnboxI64 {
                        val,
                        to_ty: TypeExpr::F64,
                    } => {
                        u.insert(idx);
                        unboxed = true;
                        v = *val;
                    }
                    _ => break,
                }
            }
            if !unboxed {
                return None;
            }
            let &vg_idx = def_idx.get(&v)?;
            let SsaOp::VecGet {
                vec_val,
                idx: elem_idx,
                unchecked,
                ..
            } = prefix[vg_idx].op
            else {
                return None;
            };
            u.insert(vg_idx);
            match_iv(elem_idx, u)?;
            let (vh, vs) = match_invariant_handle(vec_val, u)?;
            Some((vh, vs, !unchecked))
        };

    let is_sub = top_op == BinOp::Sub;
    let candidates: &[(ValueId, ValueId)] = if is_sub {
        &[(top_lhs, top_rhs)]
    } else {
        &[(top_lhs, top_rhs), (top_rhs, top_lhs)]
    };
    for &(y_cand, mul_cand) in candidates {
        let mut u2 = used.clone();
        let Some((y_vec, y_slot, checked_y)) = match_f64_vec_get(y_cand, &mut u2) else {
            continue;
        };
        let Some(&midx) = def_idx.get(&mul_cand) else {
            continue;
        };
        let SsaOp::BinOp {
            op: BinOp::Mul,
            lhs: ml,
            rhs: mr,
        } = prefix[midx].op
        else {
            continue;
        };
        u2.insert(midx);
        for (x_cand, s_cand) in [(ml, mr), (mr, ml)] {
            let mut u3 = u2.clone();
            let Some((x_vec, x_slot, checked_x)) = match_f64_vec_get(x_cand, &mut u3) else {
                continue;
            };
            let scalar_info = if let Some(&sidx) = def_idx.get(&s_cand) {
                match &prefix[sidx].op {
                    SsaOp::ConstFloat(c) => {
                        u3.insert(sidx);
                        Some((s_cand, None, Some(c.to_bits())))
                    }
                    SsaOp::Load { ptr, ty }
                        if *ptr != iv_slot
                            && *ptr != acc_slot
                            && alloca_ids.contains(ptr)
                            && matches!(ty, TypeExpr::F64) =>
                    {
                        u3.insert(sidx);
                        Some((s_cand, Some(*ptr), None))
                    }
                    _ => None,
                }
            } else {
                Some((s_cand, None, None))
            };
            let Some((scalar_val, scalar_slot, scalar_const)) = scalar_info else {
                continue;
            };
            if u3.len() == prefix.len() {
                return Some(SsaSimdKind::VecAxpyReduce {
                    y_vec,
                    y_slot,
                    x_vec,
                    x_slot,
                    scalar_val,
                    scalar_slot,
                    scalar_const,
                    is_sub,
                    checked_y,
                    checked_x,
                });
            }
        }
    }
    None
}

/// Match element-wise vector writeback loops (`VecMap2` and SoA `VecAxpy`):
///   - `for i in start..end { dst[i] = a[i] op b[i]; }`
///   - `for i in start..end { dst[i] = y[i] +/- x[i] * scalar; }`
fn try_match_vec_writeback(
    prefix: &[SsaInst],
    def_idx: &HashMap<ValueId, usize>,
    iv_slot: ValueId,
    alloca_ids: &BTreeSet<ValueId>,
) -> Option<SsaSimdKind> {
    let set_idx = prefix.len() - 1;
    let SsaOp::VecSet {
        vec_val: dst_vec,
        idx: dst_idx,
        val: raw_set_val,
        unchecked: dst_unchecked,
        ..
    } = prefix[set_idx].op
    else {
        return None;
    };
    // No other stores or VecSets in prefix.
    if prefix[..set_idx]
        .iter()
        .any(|i| matches!(i.op, SsaOp::Store { .. } | SsaOp::VecSet { .. }))
    {
        return None;
    }

    let mut used: BTreeSet<usize> = BTreeSet::new();
    used.insert(set_idx);

    let match_iv = |mut v: ValueId, used: &mut BTreeSet<usize>| -> Option<()> {
        loop {
            let &idx = def_idx.get(&v)?;
            match &prefix[idx].op {
                SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                    used.insert(idx);
                    v = *val;
                }
                SsaOp::Load { ptr, .. } if *ptr == iv_slot => {
                    used.insert(idx);
                    return Some(());
                }
                _ => return None,
            }
        }
    };

    let match_invariant_handle =
        |v: ValueId, used: &mut BTreeSet<usize>| -> Option<(ValueId, Option<ValueId>)> {
            if let Some(&vidx) = def_idx.get(&v) {
                match &prefix[vidx].op {
                    SsaOp::Load { ptr, .. }
                        if *ptr != iv_slot
                            && (alloca_ids.contains(ptr) || !def_idx.contains_key(ptr)) =>
                    {
                        used.insert(vidx);
                        Some((v, Some(*ptr)))
                    }
                    _ => None,
                }
            } else {
                Some((v, None))
            }
        };

    match_iv(dst_idx, &mut used)?;
    let (dst_vec, dst_slot) = match_invariant_handle(dst_vec, &mut used)?;

    // Peel BoxI64 / Coerce / Copy on `raw_set_val` to see whether this is `f64` or integer.
    let mut expr_val = raw_set_val;
    let mut is_f64 = false;
    loop {
        let &idx = def_idx.get(&expr_val)?;
        match &prefix[idx].op {
            SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                used.insert(idx);
                expr_val = *val;
            }
            SsaOp::BoxI64(val) => {
                used.insert(idx);
                if def_idx
                    .get(val)
                    .is_some_and(|&vi| prefix[vi].ty == SsaType::F64)
                {
                    is_f64 = true;
                }
                expr_val = *val;
            }
            _ => break,
        }
    }
    let &top_idx = def_idx.get(&expr_val)?;
    if prefix[top_idx].ty == SsaType::F64 {
        is_f64 = true;
    }
    let SsaOp::BinOp {
        op: top_op,
        lhs: top_lhs,
        rhs: top_rhs,
    } = prefix[top_idx].op
    else {
        return None;
    };
    used.insert(top_idx);

    let match_vec_get = |mut v: ValueId,
                         expect_f64: bool,
                         used: &mut BTreeSet<usize>|
     -> Option<(ValueId, Option<ValueId>, bool, usize)> {
        let mut unboxed = false;
        loop {
            let &idx = def_idx.get(&v)?;
            match &prefix[idx].op {
                SsaOp::Coerce { val, .. } | SsaOp::Copy(val) => {
                    used.insert(idx);
                    v = *val;
                }
                SsaOp::UnboxI64 {
                    val,
                    to_ty: TypeExpr::F64,
                } if expect_f64 => {
                    used.insert(idx);
                    unboxed = true;
                    v = *val;
                }
                _ => break,
            }
        }
        if expect_f64 && !unboxed {
            return None;
        }
        let &vg_idx = def_idx.get(&v)?;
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
        match_iv(elem_idx, used)?;
        let (vh, vs) = match_invariant_handle(vec_val, used)?;
        Some((vh, vs, !unchecked, vg_idx))
    };

    // Pattern 1: `VecMap2` (`dst[i] = a[i] op b[i]`)
    let map_op = if is_f64 {
        match top_op {
            BinOp::Add => Some(VecSimdOp::Add),
            BinOp::Sub => Some(VecSimdOp::Sub),
            BinOp::Mul => Some(VecSimdOp::Mul),
            _ => None,
        }
    } else {
        match top_op {
            BinOp::Add | BinOp::WrapAdd => Some(VecSimdOp::Add),
            BinOp::Sub | BinOp::WrapSub => Some(VecSimdOp::Sub),
            BinOp::BitXor => Some(VecSimdOp::BitXor),
            BinOp::BitAnd => Some(VecSimdOp::BitAnd),
            BinOp::BitOr => Some(VecSimdOp::BitOr),
            _ => None,
        }
    };
    if let Some(op) = map_op {
        let mut u1 = used.clone();
        if let (
            Some((a_vec, a_slot, checked_a, read_a)),
            Some((b_vec, b_slot, checked_b, read_b)),
        ) = (
            match_vec_get(top_lhs, is_f64, &mut u1),
            match_vec_get(top_rhs, is_f64, &mut u1),
        ) {
            if u1.len() == prefix.len() {
                return Some(SsaSimdKind::VecMap2 {
                    dst_vec,
                    dst_slot,
                    a_vec,
                    a_slot,
                    b_vec,
                    b_slot,
                    op,
                    is_f64,
                    checked_dst: !dst_unchecked,
                    checked_a,
                    checked_b,
                    // The first bounds fault is that of the first read.
                    b_first: read_b < read_a,
                });
            }
        }
    }

    // Pattern 2: `VecAxpy` (`dst[i] = y[i] +/- x[i] * scalar`, or `x[i] * scalar + y[i]`)
    if is_f64 && matches!(top_op, BinOp::Add | BinOp::Sub) {
        let is_sub = top_op == BinOp::Sub;
        let candidates: &[(ValueId, ValueId)] = if is_sub {
            &[(top_lhs, top_rhs)]
        } else {
            &[(top_lhs, top_rhs), (top_rhs, top_lhs)]
        };
        for &(y_cand, mul_cand) in candidates {
            let mut u2 = used.clone();
            let Some((y_vec, y_slot, checked_y, _)) = match_vec_get(y_cand, true, &mut u2) else {
                continue;
            };
            let Some(&midx) = def_idx.get(&mul_cand) else {
                continue;
            };
            let SsaOp::BinOp {
                op: BinOp::Mul,
                lhs: ml,
                rhs: mr,
            } = prefix[midx].op
            else {
                continue;
            };
            u2.insert(midx);
            for (x_cand, s_cand) in [(ml, mr), (mr, ml)] {
                let mut u3 = u2.clone();
                let Some((x_vec, x_slot, checked_x, _)) = match_vec_get(x_cand, true, &mut u3)
                else {
                    continue;
                };
                // Scalar must be loop-invariant (defined outside body_bb, ConstFloat, or invariant alloca).
                let scalar_info = if let Some(&sidx) = def_idx.get(&s_cand) {
                    match &prefix[sidx].op {
                        SsaOp::ConstFloat(c) => {
                            u3.insert(sidx);
                            Some((s_cand, None, Some(c.to_bits())))
                        }
                        SsaOp::Load { ptr, ty }
                            if *ptr != iv_slot
                                && alloca_ids.contains(ptr)
                                && matches!(ty, TypeExpr::F64) =>
                        {
                            u3.insert(sidx);
                            Some((s_cand, Some(*ptr), None))
                        }
                        _ => None,
                    }
                } else {
                    Some((s_cand, None, None))
                };
                let Some((scalar_val, scalar_slot, scalar_const)) = scalar_info else {
                    continue;
                };
                if u3.len() == prefix.len() {
                    return Some(SsaSimdKind::VecAxpy {
                        dst_vec,
                        dst_slot,
                        y_vec,
                        y_slot,
                        x_vec,
                        x_slot,
                        scalar_val,
                        scalar_slot,
                        scalar_const,
                        is_sub,
                        checked_dst: !dst_unchecked,
                        checked_y,
                        checked_x,
                    });
                }
            }
        }
    }

    None
}
