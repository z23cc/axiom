use super::*;
use crate::opt::concurrent::CTX;

// ============================================================================

pub(super) struct FnSigInfo {
    pub(super) ret_ty: SsaType,
    pub(super) is_pure: bool,
}

/// Whether calls to the named function are pure.
type PureFns<'p, 'a> = &'p mut dyn FnMut(&'a str) -> bool;

fn expr_is_pure_for_dce<'a>(e: &'a Expr, pure_fns: PureFns<'_, 'a>) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _) => true,
        Expr::Unary { op, expr, .. } => !op.can_fault(expr) && expr_is_pure_for_dce(expr, pure_fns),
        Expr::FieldAccess { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => expr_is_pure_for_dce(expr, pure_fns),
        Expr::Binary { op, lhs, rhs, .. } => {
            // The effect list alone cannot tell us whether a call can trap.
            !op.can_fault(rhs)
                && expr_is_pure_for_dce(lhs, pure_fns)
                && expr_is_pure_for_dce(rhs, pure_fns)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .all(|(_, v)| expr_is_pure_for_dce(v, pure_fns)),
        Expr::Call { callee, args, .. } => {
            pure_fns(callee)
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_pure_for_dce(&a.expr, pure_fns))
        }
        Expr::MethodCall { receiver, args, .. } => {
            receiver == "Math"
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_pure_for_dce(&a.expr, pure_fns))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_is_pure_for_dce(cond, pure_fns)
                && block_is_pure_for_dce(then_blk, pure_fns)
                && block_is_pure_for_dce(else_blk, pure_fns)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_is_pure_for_dce(scrutinee, pure_fns)
                && arms.iter().all(|a| {
                    a.guard
                        .as_ref()
                        .is_none_or(|g| expr_is_pure_for_dce(g, pure_fns))
                        && expr_is_pure_for_dce(&a.body, pure_fns)
                })
        }
        _ => false,
    }
}

fn block_is_pure_for_dce<'a>(blk: &'a Block, pure_fns: PureFns<'_, 'a>) -> bool {
    for s in &blk.stmts {
        let ok = match s {
            Stmt::Let { value, .. } => expr_is_pure_for_dce(value, pure_fns),
            Stmt::Assign {
                target,
                value,
                op: AssignOp::Assign,
                ..
            } => {
                matches!(target, LValue::Var(_, _) | LValue::Field { .. })
                    && expr_is_pure_for_dce(value, pure_fns)
            }
            Stmt::Return { value, .. } => value
                .as_ref()
                .is_none_or(|v| expr_is_pure_for_dce(v, pure_fns)),
            Stmt::ExprStmt { expr, .. } => expr_is_pure_for_dce(expr, pure_fns),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_is_pure_for_dce(cond, pure_fns)
                    && block_is_pure_for_dce(then_blk, pure_fns)
                    && else_blk
                        .as_ref()
                        .is_none_or(|eb| block_is_pure_for_dce(eb, pure_fns))
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                expr_is_pure_for_dce(start, pure_fns)
                    && expr_is_pure_for_dce(end, pure_fns)
                    && block_is_pure_for_dce(body, pure_fns)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    blk.tail
        .as_deref()
        .is_none_or(|t| expr_is_pure_for_dce(t, pure_fns))
}

/// Calls whose results may be discarded. Start from trap-free leaves and
/// release a caller only after every callee qualifies. This leaves cycles,
/// unbounded loops and callers of fallible functions live in linear time.
pub(super) fn compute_pure_fns(m: &Module) -> HashSet<&str> {
    let candidates: BTreeMap<&str, &FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if f.type_params.is_empty() => Some(f),
            _ => None,
        })
        .filter(|f| {
            let is_drop = f.name.ends_with("__drop") || f.name.starts_with("__ax_drop_glue_");
            let has_mut_take_or_handle = f.params.iter().any(|p| {
                p.mode != ParamMode::Read
                    || matches!(
                        &p.ty,
                        TypeExpr::Named(n)
                            if normalize::is_map(n)
                                || matches!(n.as_str(), "Ptr" | CTX | "Tensor" | "StrBuf")
                                || n.starts_with("Channel")
                    )
            });
            !is_drop
                && f.uses.is_empty()
                && f.fails.is_empty()
                && f.requires.is_empty()
                && f.ensures.is_empty()
                && !has_mut_take_or_handle
        })
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut pure = HashSet::new();
    let mut callers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut pending = HashMap::new();
    let mut ready = Vec::new();
    for (&name, f) in &candidates {
        let mut callees = Vec::new();
        let body_ok = block_is_pure_for_dce(&f.body, &mut |callee| {
            callees.push(callee);
            candidates.contains_key(callee)
        });
        if !body_ok {
            continue;
        }
        if callees.is_empty() {
            ready.push(name);
        } else {
            pending.insert(name, callees.len());
        }
        for callee in callees {
            callers.entry(callee).or_default().push(name);
        }
    }
    while let Some(name) = ready.pop() {
        pure.insert(name);
        for &caller in callers.get(name).into_iter().flatten() {
            let count = pending.get_mut(caller).expect("caller has pending calls");
            *count -= 1;
            if *count == 0 {
                ready.push(caller);
            }
        }
    }
    pure
}

pub(super) fn collect_fn_sigs(m: &Module) -> BTreeMap<String, FnSigInfo> {
    let pure_fns = compute_pure_fns(m);
    let mut map = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item
            && f.type_params.is_empty()
        {
            map.insert(
                f.name.clone(),
                FnSigInfo {
                    ret_ty: SsaType::from_type_expr(&f.ret_ty),
                    is_pure: pure_fns.contains(f.name.as_str()),
                },
            );
        }
    }
    map
}

pub(super) fn is_scalar_or_vec_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit => true,
        TypeExpr::Named(n) => matches!(n.as_str(), "Vec" | "Vec<f64>"),
        _ => false,
    }
}

pub(super) fn is_fn_ssa_eligible(f: &FnDef) -> bool {
    eligible_with_params(f, is_scalar_or_vec_ty)
}

pub(super) fn eligible_with_params(f: &FnDef, allowed: impl Fn(&TypeExpr) -> bool) -> bool {
    if !is_scalar_or_vec_ty(&f.ret_ty) {
        return false;
    }
    if f.params
        .iter()
        .any(|p| !allowed(&p.ty) || p.mode != ParamMode::Read)
    {
        return false;
    }
    if f.name.starts_with("__ax_spawn_worker_") {
        return false;
    }
    block_is_ssa_eligible(&f.body)
}

fn block_is_ssa_eligible(b: &Block) -> bool {
    for s in &b.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty
                    && !is_scalar_or_vec_ty(t)
                {
                    return false;
                }
                if !expr_is_ssa_eligible(value) {
                    return false;
                }
            }
            Stmt::Assign { target, value, .. } => {
                if !matches!(target, LValue::Var(_, _)) {
                    return false;
                }
                if !expr_is_ssa_eligible(value) {
                    return false;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if !expr_is_ssa_eligible(cond) || !block_is_ssa_eligible(then_blk) {
                    return false;
                }
                if let Some(eb) = else_blk
                    && !block_is_ssa_eligible(eb)
                {
                    return false;
                }
            }
            Stmt::While {
                cond,
                body,
                invariants,
                decreases,
                ..
            } => {
                if !invariants.is_empty() || decreases.is_some() {
                    return false;
                }
                if !expr_is_ssa_eligible(cond) || !block_is_ssa_eligible(body) {
                    return false;
                }
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                if !expr_is_ssa_eligible(start)
                    || !expr_is_ssa_eligible(end)
                    || !block_is_ssa_eligible(body)
                {
                    return false;
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value
                    && !expr_is_ssa_eligible(v)
                {
                    return false;
                }
            }
            Stmt::ExprStmt { expr, .. } => {
                if !expr_is_ssa_eligible(expr) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    b.tail.as_deref().is_none_or(expr_is_ssa_eligible)
}

fn expr_is_ssa_eligible(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } => expr_is_ssa_eligible(expr),
        Expr::Binary {
            op: BinOp::And | BinOp::Or,
            rhs,
            ..
        } if !normalize::can_evaluate_eagerly(rhs) => false,
        Expr::Binary { lhs, rhs, .. } => expr_is_ssa_eligible(lhs) && expr_is_ssa_eligible(rhs),
        Expr::Call { args, .. } => args
            .iter()
            .all(|a| a.mode == ParamMode::Read && expr_is_ssa_eligible(&a.expr)),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                receiver.as_str(),
                "Console"
                    | "Gpu"
                    | "Tensor"
                    | "StrBuf"
                    | "Net"
                    | "Fs"
                    | "Str"
                    | crate::verify::builtins::TEXT
                    | "Clock"
                    | "Map"
                    | "StrMap"
                    | "Channel"
                    | "Arena"
                    | "Mem"
                    | CTX
                    | "Task"
            ) || receiver.starts_with("Map<")
                || receiver.starts_with("Channel<")
                || receiver.starts_with("Vec<")
            {
                return false;
            }
            if receiver == "Vec"
                && !matches!(
                    method.as_str(),
                    "new" | "new_f64" | "with_capacity" | "with_capacity_f64"
                )
            {
                return false;
            }
            if !matches!(
                method.as_str(),
                "new"
                    | "new_f64"
                    | "with_capacity"
                    | "with_capacity_f64"
                    | "reserve"
                    | "push"
                    | "pop"
                    | "get"
                    | "get_unchecked"
                    | "set"
                    | "set_unchecked"
                    | "len"
                    | "sum"
                    | "wrapping_sum"
                    | "__drop"
            ) {
                return false;
            }
            args.iter()
                .all(|a| a.mode == ParamMode::Read && expr_is_ssa_eligible(&a.expr))
        }
        _ => false,
    }
}

struct CfgBuilder<'a> {
    blocks: Vec<BasicBlock>,
    cur_bb: BlockId,
    next_val: ValueId,
    var_types: BTreeMap<String, SsaType>,
    fn_sigs: &'a BTreeMap<String, FnSigInfo>,
    has_early_return: bool,
    shadow_seen: BTreeSet<String>,
    ok: bool,
}

impl Guards for CfgBuilder<'_> {
    fn push(&mut self, ty: SsaType, op: SsaOp, span: Span) -> ValueId {
        self.emit(ty, op, span)
    }

    fn block(&self) -> &[SsaInst] {
        &self.blocks[self.cur_bb].insts
    }
}

impl<'a> CfgBuilder<'a> {
    fn new_block(&mut self, label: &str) -> BlockId {
        let id = self.blocks.len();
        self.blocks.push(BasicBlock {
            id,
            label: label.to_string(),
            phis: Vec::new(),
            insts: Vec::new(),
            term: Terminator::Unreachable,
            preds: Vec::new(),
            succs: Vec::new(),
        });
        id
    }

    fn emit(&mut self, ty: SsaType, op: SsaOp, span: Span) -> ValueId {
        let id = self.next_val;
        self.next_val += 1;
        self.blocks[self.cur_bb]
            .insts
            .push(SsaInst { id, ty, op, span });
        id
    }

    fn is_terminated(&self, bb: BlockId) -> bool {
        !matches!(self.blocks[bb].term, Terminator::Unreachable)
    }

    fn set_term(&mut self, bb: BlockId, term: Terminator) {
        self.blocks[bb].term = term;
    }

    fn lower_block(&mut self, blk: &Block) -> (Region, Option<ValueId>) {
        let mut regions: Vec<Region> = Vec::new();
        regions.push(Region::Block(self.cur_bb));

        for stmt in &blk.stmts {
            if self.is_terminated(self.cur_bb) {
                break;
            }
            match stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    // Reject variable shadowing within the same function for clean 1-to-1 SSA vars
                    if !self.shadow_seen.insert(name.clone()) {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    let decl_ty = ty.as_ref().map(SsaType::from_type_expr);
                    let (val, vty) = match (&decl_ty, value) {
                        (Some(SsaType::I64), Expr::IntLit(n, ispan)) => (
                            self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan),
                            SsaType::I64,
                        ),
                        _ => self.lower_expr(value),
                    };
                    let final_ty = decl_ty.unwrap_or(vty.clone());
                    // Cross-signedness or int/float coercions need explicit `SsaOp::Coerce` in Full-SSA
                    if final_ty != vty
                        && matches!(
                            (&vty, &final_ty),
                            (SsaType::U64, SsaType::I64)
                                | (SsaType::I64, SsaType::U64)
                                | (SsaType::F64, SsaType::U64 | SsaType::I64)
                                | (SsaType::U64 | SsaType::I64, SsaType::F64)
                        )
                    {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    self.var_types.insert(name.clone(), final_ty.clone());
                    self.emit(SsaType::Unit, SsaOp::StoreVar(name.clone(), val), *span);
                }
                Stmt::Assign {
                    target: LValue::Var(name, tspan),
                    op,
                    value,
                    span,
                } => {
                    let vty = self.var_types.get(name).cloned().unwrap_or(SsaType::U64);
                    let (rhs, rhs_ty) = match (&vty, value) {
                        (SsaType::I64, Expr::IntLit(n, ispan)) => (
                            self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan),
                            SsaType::I64,
                        ),
                        _ => self.lower_expr(value),
                    };
                    if (vty == SsaType::F64) != (rhs_ty == SsaType::F64)
                        || (vty == SsaType::U64 && rhs_ty == SsaType::I64)
                        || (*op == AssignOp::Assign
                            && vty == SsaType::I64
                            && rhs_ty == SsaType::U64)
                    {
                        self.ok = false;
                    }
                    let final_val = match op {
                        AssignOp::Assign => rhs,
                        AssignOp::AddAssign | AssignOp::SubAssign => {
                            let cur = self.emit(vty.clone(), SsaOp::LoadVar(name.clone()), *tspan);
                            let bop = match op {
                                AssignOp::AddAssign => BinOp::Add,
                                AssignOp::SubAssign => BinOp::Sub,
                                AssignOp::Assign => unreachable!(),
                            };
                            self.emit(
                                vty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs,
                                },
                                *span,
                            )
                        }
                    };
                    self.emit(
                        SsaType::Unit,
                        SsaOp::StoreVar(name.clone(), final_val),
                        *span,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    let _ = self.lower_expr(expr);
                }
                Stmt::Return { value, .. } => {
                    self.has_early_return = true;
                    let rv = value.as_ref().map(|e| self.lower_expr(e).0);
                    let cur = self.cur_bb;
                    self.set_term(cur, Terminator::Return(rv));
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let (cval, _) = self.lower_expr(cond);
                    let cond_bb = self.cur_bb;
                    let then_entry = self.new_block("if_then");
                    let else_entry = self.new_block("if_else");
                    let merge_bb = self.new_block("if_merge");
                    self.set_term(
                        cond_bb,
                        Terminator::Branch {
                            cond: cval,
                            then_bb: then_entry,
                            else_bb: else_entry,
                        },
                    );

                    self.cur_bb = then_entry;
                    let (then_region, _) = self.lower_block(then_blk);
                    let then_exit = self.cur_bb;
                    if !self.is_terminated(then_exit) {
                        self.set_term(then_exit, Terminator::Jump(merge_bb));
                    }

                    self.cur_bb = else_entry;
                    let else_region = if let Some(eb) = else_blk {
                        let (er, _) = self.lower_block(eb);
                        er
                    } else {
                        Region::Block(else_entry)
                    };
                    let else_exit = self.cur_bb;
                    if !self.is_terminated(else_exit) {
                        self.set_term(else_exit, Terminator::Jump(merge_bb));
                    }

                    regions.push(Region::If {
                        cond_bb,
                        then_entry,
                        then_region: Box::new(then_region),
                        then_exit,
                        else_entry,
                        else_region: Box::new(else_region),
                        else_exit,
                        merge_bb,
                    });
                    self.cur_bb = merge_bb;
                    regions.push(Region::Block(merge_bb));
                }
                Stmt::While { cond, body, .. } => {
                    let preheader_bb = self.cur_bb;
                    let header_bb = self.new_block("while_hdr");
                    let body_bb = self.new_block("while_body");
                    let exit_bb = self.new_block("while_exit");
                    self.set_term(preheader_bb, Terminator::Jump(header_bb));

                    self.cur_bb = header_bb;
                    let (cval, _) = self.lower_expr(cond);
                    self.set_term(
                        header_bb,
                        Terminator::Branch {
                            cond: cval,
                            then_bb: body_bb,
                            else_bb: exit_bb,
                        },
                    );

                    self.cur_bb = body_bb;
                    let (body_region, _) = self.lower_block(body);
                    let latch_bb = self.cur_bb;
                    if !self.is_terminated(latch_bb) {
                        self.set_term(latch_bb, Terminator::Jump(header_bb));
                    }

                    regions.push(Region::While {
                        preheader_bb,
                        header_bb,
                        body_region: Box::new(body_region),
                        latch_bb,
                    });
                    self.cur_bb = exit_bb;
                    regions.push(Region::Block(exit_bb));
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    span,
                } => {
                    if !self.shadow_seen.insert(var.clone()) {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    let (start_val, _) = self.lower_expr(start);
                    let (end_val, _) = self.lower_expr(end);
                    self.var_types.insert(var.clone(), SsaType::U64);
                    self.emit(
                        SsaType::Unit,
                        SsaOp::StoreVar(var.clone(), start_val),
                        *span,
                    );

                    let preheader_bb = self.cur_bb;
                    let header_bb = self.new_block("for_hdr");
                    let body_bb = self.new_block("for_body");
                    let exit_bb = self.new_block("for_exit");
                    self.set_term(preheader_bb, Terminator::Jump(header_bb));

                    self.cur_bb = header_bb;
                    let iv_load = self.emit(SsaType::U64, SsaOp::LoadVar(var.clone()), *span);
                    let cond = self.emit(
                        SsaType::Bool,
                        SsaOp::BinOp {
                            op: BinOp::Lt,
                            lhs: iv_load,
                            rhs: end_val,
                        },
                        *span,
                    );
                    self.set_term(
                        header_bb,
                        Terminator::Branch {
                            cond,
                            then_bb: body_bb,
                            else_bb: exit_bb,
                        },
                    );

                    self.cur_bb = body_bb;
                    let (body_region, _) = self.lower_block(body);
                    let latch_bb = self.cur_bb;
                    if !self.is_terminated(latch_bb) {
                        let cur_iv = self.emit(SsaType::U64, SsaOp::LoadVar(var.clone()), *span);
                        let one = self.emit(SsaType::U64, SsaOp::ConstInt(1), *span);
                        let next_iv = self.emit(
                            SsaType::U64,
                            SsaOp::BinOp {
                                op: BinOp::Add,
                                lhs: cur_iv,
                                rhs: one,
                            },
                            *span,
                        );
                        self.emit(SsaType::Unit, SsaOp::StoreVar(var.clone(), next_iv), *span);
                        self.set_term(latch_bb, Terminator::Jump(header_bb));
                    }

                    regions.push(Region::ForRange {
                        var: var.clone(),
                        preheader_bb,
                        start_val,
                        end_val,
                        header_bb,
                        iv_phi_id: iv_load,
                        body_region: Box::new(body_region),
                        latch_bb,
                    });
                    self.cur_bb = exit_bb;
                    regions.push(Region::Block(exit_bb));
                }
                _ => {
                    self.ok = false;
                    return (Region::Seq(regions), None);
                }
            }
        }

        let tail_val = if !self.is_terminated(self.cur_bb) {
            blk.tail.as_deref().map(|t| self.lower_expr(t).0)
        } else {
            None
        };
        (Region::Seq(regions), tail_val)
    }

    fn lower_expr(&mut self, e: &Expr) -> (ValueId, SsaType) {
        match e {
            Expr::IntLit(v, sp) => {
                let ty = if *v < 0 { SsaType::I64 } else { SsaType::U64 };
                (self.emit(ty.clone(), SsaOp::ConstInt(*v), *sp), ty)
            }
            Expr::FloatLit(v, sp) => (
                self.emit(SsaType::F64, SsaOp::ConstFloat(f64::from_bits(*v)), *sp),
                SsaType::F64,
            ),
            Expr::BoolLit(b, sp) => (
                self.emit(SsaType::Bool, SsaOp::ConstBool(*b), *sp),
                SsaType::Bool,
            ),
            Expr::StrLit(s, sp) => (
                self.emit(SsaType::Str, SsaOp::ConstStr(s.clone()), *sp),
                SsaType::Str,
            ),
            Expr::Var(n, sp) => {
                let ty = self.var_types.get(n).cloned().unwrap_or(SsaType::U64);
                (self.emit(ty.clone(), SsaOp::LoadVar(n.clone()), *sp), ty)
            }
            Expr::Unary { op, expr, span } => {
                let (v, vty) = self.lower_expr(expr);
                if vty != SsaType::F64 && op.can_fault(expr) {
                    return (self.negate(v, *span), SsaType::I64);
                }
                let ty = match op {
                    UnaryOp::Not => SsaType::Bool,
                    UnaryOp::Neg => {
                        if vty == SsaType::F64 {
                            SsaType::F64
                        } else {
                            SsaType::I64
                        }
                    }
                };
                (
                    self.emit(ty.clone(), SsaOp::UnaryOp { op: *op, val: v }, *span),
                    ty,
                )
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let (mut l, mut lty) = self.lower_expr(lhs);
                let (mut r, mut rty) = self.lower_expr(rhs);
                // Untyped integer literals inherit `i64` when paired with an `i64` operand.
                if lty == SsaType::I64
                    && matches!(rhs.as_ref(), Expr::IntLit(..))
                    && rty == SsaType::U64
                {
                    if let Expr::IntLit(n, ispan) = rhs.as_ref() {
                        r = self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan);
                        rty = SsaType::I64;
                    }
                } else if rty == SsaType::I64
                    && matches!(lhs.as_ref(), Expr::IntLit(..))
                    && lty == SsaType::U64
                    && let Expr::IntLit(n, ispan) = lhs.as_ref()
                {
                    l = self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan);
                    lty = SsaType::I64;
                }
                // Bail out on mixed integer/float or mixed signed/unsigned variable operations
                // so Full-SSA emits exact coercions and signed comparisons.
                if (lty == SsaType::F64) != (rty == SsaType::F64)
                    || matches!(
                        (&lty, &rty),
                        (SsaType::U64, SsaType::I64) | (SsaType::I64, SsaType::U64)
                    )
                {
                    self.ok = false;
                }
                if lty != SsaType::F64 {
                    let signed = (lty == SsaType::I64, rty == SsaType::I64);
                    self.check_operands(*op, (l, r), signed, *span);
                }
                let ty = match op {
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or => SsaType::Bool,
                    _ => {
                        if lty == SsaType::F64 || rty == SsaType::F64 {
                            SsaType::F64
                        } else if lty == SsaType::I64 || rty == SsaType::I64 {
                            SsaType::I64
                        } else {
                            SsaType::U64
                        }
                    }
                };
                (
                    self.emit(
                        ty.clone(),
                        SsaOp::BinOp {
                            op: *op,
                            lhs: l,
                            rhs: r,
                        },
                        *span,
                    ),
                    ty,
                )
            }
            Expr::Call { callee, args, span } if callee == "assert" && args.len() == 1 => {
                let (cond, ty) = self.lower_expr(&args[0].expr);
                self.ok &= ty == SsaType::Bool;
                let fault = Fault::Assertion;
                let id = self.emit(SsaType::Unit, SsaOp::Assert { cond, fault }, *span);
                (id, SsaType::Unit)
            }
            Expr::Call { callee, args, span } => {
                let lowered_args: Vec<(ParamMode, ValueId)> = args
                    .iter()
                    .map(|a| (a.mode, self.lower_expr(&a.expr).0))
                    .collect();
                let runtime = callee.strip_prefix("runtime.");
                if let Some(read @ (normalize::MAP_READ | normalize::MAP_HAS)) = runtime {
                    let find = SsaOp::RuntimeCall {
                        callee: "axiom_map_at".into(),
                        args: lowered_args,
                    };
                    let ptr = self.emit(SsaType::Ptr(CTX.into()), find, *span);
                    let cond = self.emit(SsaType::Bool, SsaOp::IntToBool(ptr), *span);
                    if read == normalize::MAP_HAS {
                        return (cond, SsaType::Bool);
                    }
                    let fault = Fault::Index;
                    self.emit(SsaType::Unit, SsaOp::Assert { cond, fault }, *span);
                    let ty = TypeExpr::U64;
                    let word = self.emit(SsaType::U64, SsaOp::Load { ptr, ty }, *span);
                    return (word, SsaType::U64);
                }
                let (ret_ty, pure) = match runtime {
                    Some(sym) => (normalize::runtime_ret_ty(sym), false),
                    None => self
                        .fn_sigs
                        .get(callee)
                        .map(|s| (s.ret_ty.clone(), s.is_pure))
                        .unwrap_or((SsaType::U64, false)),
                };
                (
                    self.emit(
                        ret_ty.clone(),
                        if let Some(sym) = runtime {
                            SsaOp::RuntimeCall {
                                callee: sym.into(),
                                args: lowered_args,
                            }
                        } else {
                            SsaOp::Call {
                                callee: callee.clone(),
                                args: lowered_args,
                                pure,
                            }
                        },
                        *span,
                    ),
                    ret_ty,
                )
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if receiver == "Vec" {
                    let ret_ty = match method.as_str() {
                        "new_f64" | "with_capacity_f64" => SsaType::Ptr("Vec<f64>".into()),
                        _ => SsaType::Ptr("Vec".into()),
                    };
                    let mut lowered_args = Vec::with_capacity(args.len());
                    for a in args {
                        let (v, ty) = self.lower_expr(&a.expr);
                        if matches!(method.as_str(), "with_capacity" | "with_capacity_f64")
                            && !matches!(ty, SsaType::U64 | SsaType::I64)
                        {
                            self.ok = false;
                        }
                        lowered_args.push((a.mode, v));
                    }
                    return (
                        self.emit(
                            ret_ty.clone(),
                            SsaOp::MethodCall {
                                receiver_val: None,
                                receiver_name: receiver.clone(),
                                method: method.clone(),
                                args: lowered_args,
                                pure: false,
                            },
                            *span,
                        ),
                        ret_ty,
                    );
                }
                let rty = self
                    .var_types
                    .get(receiver)
                    .cloned()
                    .unwrap_or(SsaType::Ptr("Vec".into()));
                let elem_ty = match &rty {
                    SsaType::Ptr(n) if n == "Vec<f64>" => SsaType::F64,
                    _ => SsaType::U64,
                };
                let vec_val = self.emit(rty.clone(), SsaOp::LoadVar(receiver.clone()), *span);
                match method.as_str() {
                    "get" | "get_unchecked" if args.len() == 1 => {
                        let (idx, idx_ty) = self.lower_expr(&args[0].expr);
                        if !matches!(idx_ty, SsaType::U64 | SsaType::I64) {
                            self.ok = false;
                        }
                        let id = self.emit(
                            elem_ty.clone(),
                            SsaOp::VecGet {
                                vec_name: receiver.clone(),
                                vec_val,
                                idx,
                                unchecked: method == "get_unchecked",
                            },
                            *span,
                        );
                        (id, elem_ty)
                    }
                    "set" | "set_unchecked" if args.len() == 2 => {
                        let (idx, idx_ty) = self.lower_expr(&args[0].expr);
                        let (val, val_ty) = self.lower_expr(&args[1].expr);
                        if !matches!(idx_ty, SsaType::U64 | SsaType::I64) || val_ty != elem_ty {
                            self.ok = false;
                        }
                        let id = self.emit(
                            SsaType::Unit,
                            SsaOp::VecSet {
                                vec_name: receiver.clone(),
                                vec_val,
                                idx,
                                val,
                                unchecked: method == "set_unchecked",
                            },
                            *span,
                        );
                        (id, SsaType::Unit)
                    }
                    "len" if args.is_empty() => {
                        let id = self.emit(
                            SsaType::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.clone(),
                                vec_val,
                            },
                            *span,
                        );
                        (id, SsaType::U64)
                    }
                    _ => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        for a in args {
                            let (v, ty) = self.lower_expr(&a.expr);
                            if method == "push" && ty != elem_ty {
                                self.ok = false;
                            }
                            if method == "reserve" && !matches!(ty, SsaType::U64 | SsaType::I64) {
                                self.ok = false;
                            }
                            lowered_args.push((a.mode, v));
                        }
                        let ret_ty = match method.as_str() {
                            "sum" | "wrapping_sum" => elem_ty,
                            "pop" => elem_ty,
                            _ => SsaType::Unit,
                        };
                        let id = self.emit(
                            ret_ty.clone(),
                            SsaOp::MethodCall {
                                receiver_val: Some(vec_val),
                                receiver_name: receiver.clone(),
                                method: method.clone(),
                                args: lowered_args,
                                pure: false,
                            },
                            *span,
                        );
                        (id, ret_ty)
                    }
                }
            }
            _ => {
                self.ok = false;
                (
                    self.emit(SsaType::U64, SsaOp::ConstInt(0), e.span()),
                    SsaType::U64,
                )
            }
        }
    }
}

pub(super) fn build_ssa_fn(f: &FnDef, fn_sigs: &BTreeMap<String, FnSigInfo>) -> Option<SsaFn> {
    let mut b = CfgBuilder {
        blocks: Vec::new(),
        cur_bb: 0,
        next_val: 0,
        var_types: BTreeMap::new(),
        fn_sigs,
        has_early_return: false,
        shadow_seen: BTreeSet::new(),
        ok: true,
    };
    let entry = b.new_block("entry");
    b.cur_bb = entry;

    let mut params = Vec::with_capacity(f.params.len());
    for (idx, p) in f.params.iter().enumerate() {
        let sty = SsaType::from_type_expr(&p.ty);
        b.shadow_seen.insert(p.name.clone());
        b.var_types.insert(p.name.clone(), sty.clone());
        let pid = b.emit(sty.clone(), SsaOp::Param(idx, p.name.clone()), p.span);
        b.emit(SsaType::Unit, SsaOp::StoreVar(p.name.clone(), pid), p.span);
        params.push((p.name.clone(), sty, pid));
    }

    let (region, tail_val) = b.lower_block(&f.body);
    if !b.ok {
        return None;
    }
    let last_bb = b.cur_bb;
    if !b.is_terminated(last_bb) {
        b.set_term(last_bb, Terminator::Return(tail_val));
    }

    let mut ssa = SsaFn {
        name: f.name.clone(),
        params,
        ret_ty: SsaType::from_type_expr(&f.ret_ty),
        blocks: b.blocks,
        entry,
        next_val: b.next_val,
        idom: Vec::new(),
        dom_children: Vec::new(),
        dom_frontiers: Vec::new(),
        region,
        stats: SsaOptStats::default(),
        modified: false,
        has_early_return: b.has_early_return,
        var_types: b.var_types,
        is_full_ssa: false,
        param_modes: f.params.iter().map(|p| p.mode).collect(),
        worker_kind: None,
    };
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    ssa.compute_dominance_frontiers();
    ssa.promote_to_minimal_ssa();
    Some(ssa)
}

// ============================================================================
// DOMINATORS, DOMINANCE FRONTIERS & CYTRON MINIMAL SSA (`mem2reg`)
