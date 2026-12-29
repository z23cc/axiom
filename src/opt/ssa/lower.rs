//! Complete AST -> Middle-End SSA IR lowering (`src/opt/ssa/lower.rs`).
//!
//! Lowers **100% of post-monomorphization Axiom functions** into typed CFG SSA IR (`SsaFn`)
//! so LLVM, ARM64 JIT, and x86_64 JIT consume ONE unified SSA IR with ZERO AST fallback.

use super::*;

fn join_branch_ty(acc: Option<TypeExpr>, next: TypeExpr) -> TypeExpr {
    match (acc, next) {
        (None, b) => b,
        (Some(TypeExpr::F64), _) | (_, TypeExpr::F64) => TypeExpr::F64,
        (Some(TypeExpr::I64), _) | (_, TypeExpr::I64) => TypeExpr::I64,
        (Some(TypeExpr::Unit), b) => b,
        (Some(a), TypeExpr::Unit) => a,
        (Some(a), _) => a,
    }
}

#[derive(Clone)]
struct VarSlot {
    ptr: ValueId,
    ty: TypeExpr,
}

struct FullLowerCtx<'m, 'c> {
    module: &'m SsaLowering<'m>,
    proven_fn: bool,
    par_counter: &'c mut usize,
    extra_workers: Vec<SsaFn>,
    blocks: Vec<BasicBlock>,
    cur_bb: BlockId,
    next_val: ValueId,
    val_types: HashMap<ValueId, TypeExpr>,
    proven_ops: BTreeSet<ValueId>,
    strictly_lt_max: BTreeSet<String>,
    arena_depth: usize,
    current_ret_ty: TypeExpr,
}

pub(super) fn lower_fn_to_full_ssa(
    f: &FnDef,
    module: &SsaLowering,
    proven_fn: bool,
    par_counter: &mut usize,
) -> Result<(SsaFn, Vec<SsaFn>), String> {
    let mut ctx = FullLowerCtx::new(module, proven_fn, par_counter, f.ret_ty.clone());
    let entry = ctx.new_block("entry");
    ctx.cur_bb = entry;

    let mut env: BTreeMap<String, VarSlot> = BTreeMap::new();
    let mut ssa_params = Vec::with_capacity(f.params.len());
    let mut param_modes = Vec::with_capacity(f.params.len());
    for (idx, p) in f.params.iter().enumerate() {
        let pty = unwrap_ty(&p.ty);
        param_modes.push(p.mode);
        if p.mode == ParamMode::Mut {
            let ptr = ctx.emit(
                SsaType::Ptr("__slot".into()),
                TypeExpr::Named("__slot".into()),
                SsaOp::ParamPtr(idx, p.name.clone()),
                p.span,
            );
            ssa_params.push((p.name.clone(), SsaType::Ptr("__slot".into()), ptr));
            env.insert(p.name.clone(), VarSlot { ptr, ty: pty });
        } else {
            let sty = ctx.ssa_ty(&pty);
            let pv = ctx.emit(sty, pty.clone(), SsaOp::Param(idx, p.name.clone()), p.span);
            ssa_params.push((p.name.clone(), ctx.ssa_ty(&pty), pv));
            let slot = ctx.emit_alloca(&pty, p.span);
            ctx.emit_store(slot, pv, p.span);
            env.insert(p.name.clone(), VarSlot { ptr: slot, ty: pty });
        }
    }

    let (terminated, tail_val) = ctx.lower_block(&f.body, &mut env)?;
    if !terminated && !ctx.is_terminated(ctx.cur_bb) {
        let ret_ty = unwrap_ty(&f.ret_ty);
        let rv = if let Some(tv) = tail_val {
            Some(ctx.coerce(tv, &ret_ty, f.body.span))
        } else if ret_ty == TypeExpr::Unit {
            None
        } else {
            Some(ctx.default_val(&ret_ty, f.body.span))
        };
        ctx.set_term(ctx.cur_bb, Terminator::Return(rv));
    }

    let mut extra = std::mem::take(&mut ctx.extra_workers);
    let mut ssa = SsaFn {
        name: f.name.clone(),
        params: ssa_params,
        ret_ty: ctx.ssa_ty(&unwrap_ty(&f.ret_ty)),
        blocks: ctx.blocks,
        entry,
        next_val: ctx.next_val,
        idom: Vec::new(),
        dom_children: Vec::new(),
        dom_frontiers: Vec::new(),
        region: Region::Block(entry),
        stats: SsaOptStats::default(),
        modified: false,
        has_early_return: false,
        var_types: BTreeMap::new(),
        is_full_ssa: true,
        param_modes,
        proven_ops: ctx.proven_ops,
        worker_kind: None,
    };
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    promote_single_store_allocas(&mut ssa);
    for w in &mut extra {
        w.rebuild_cfg_edges();
        w.compute_dominators();
        promote_single_store_allocas(w);
    }
    Ok((ssa, extra))
}

/// Promote non-escaping single-store `Alloca`s (immutable parameters and `let` bindings)
/// directly to their stored SSA `ValueId`, eliminating redundant `alloca`/`store`/`load`
/// traffic across LLVM, ARM64 Full-SSA, and x86_64 Full-SSA uniformly.
fn promote_single_store_allocas(ssa: &mut SsaFn) {
    let mut alloca_ids: BTreeSet<ValueId> = BTreeSet::new();
    let mut val_tys: HashMap<ValueId, SsaType> = HashMap::new();
    for (_, pty, pid) in &ssa.params {
        val_tys.insert(*pid, pty.clone());
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            val_tys.insert(phi.id, phi.ty.clone());
        }
        for inst in &bb.insts {
            val_tys.insert(inst.id, inst.ty.clone());
            if matches!(inst.op, SsaOp::Alloca(_)) {
                alloca_ids.insert(inst.id);
            }
        }
    }
    if alloca_ids.is_empty() {
        return;
    }

    let mut escaped: BTreeSet<ValueId> = BTreeSet::new();
    let mut stores: HashMap<ValueId, Vec<(BlockId, usize, ValueId)>> = HashMap::new();
    let mut loads: HashMap<ValueId, Vec<(BlockId, usize, ValueId, SsaType)>> = HashMap::new();

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(_, v) in &phi.incoming {
                if alloca_ids.contains(&v) {
                    escaped.insert(v);
                }
            }
        }
        for (idx, inst) in bb.insts.iter().enumerate() {
            match &inst.op {
                SsaOp::Store { ptr, val } => {
                    if alloca_ids.contains(val) {
                        escaped.insert(*val);
                    }
                    if alloca_ids.contains(ptr) {
                        stores.entry(*ptr).or_default().push((bb.id, idx, *val));
                    }
                }
                SsaOp::Load { ptr, .. } => {
                    if alloca_ids.contains(ptr) {
                        loads
                            .entry(*ptr)
                            .or_default()
                            .push((bb.id, idx, inst.id, inst.ty.clone()));
                    }
                }
                other => {
                    for opnd in other.operands() {
                        if alloca_ids.contains(&opnd) {
                            escaped.insert(opnd);
                        }
                    }
                }
            }
        }
        match bb.term {
            Terminator::Branch { cond, .. } if alloca_ids.contains(&cond) => {
                escaped.insert(cond);
            }
            Terminator::Return(Some(v)) if alloca_ids.contains(&v) => {
                escaped.insert(v);
            }
            _ => {}
        }
    }

    let mut remap: HashMap<ValueId, ValueId> = HashMap::new();
    let mut dead_insts: BTreeSet<ValueId> = BTreeSet::new();
    let mut dead_stores: BTreeSet<(BlockId, usize)> = BTreeSet::new();

    for &aid in &alloca_ids {
        if escaped.contains(&aid) {
            continue;
        }
        let Some(st_list) = stores.get(&aid) else {
            continue;
        };
        if st_list.len() != 1 {
            continue;
        }
        let (sbb, sidx, sval) = st_list[0];
        if sbb != ssa.entry && ssa.idom.get(sbb).copied().flatten().is_none() {
            continue;
        }
        let Some(sty) = val_tys.get(&sval) else {
            continue;
        };
        let empty = Vec::new();
        let ld_list = loads.get(&aid).unwrap_or(&empty);
        let all_dominated_and_same_ty = ld_list.iter().all(|(lbb, lidx, _, lty)| {
            if lty != sty {
                return false;
            }
            if *lbb != ssa.entry && ssa.idom.get(*lbb).copied().flatten().is_none() {
                return false;
            }
            if *lbb == sbb {
                sidx < *lidx
            } else {
                ssa.dominates(sbb, *lbb)
            }
        });
        if !all_dominated_and_same_ty {
            continue;
        }
        dead_insts.insert(aid);
        dead_stores.insert((sbb, sidx));
        for &(_, _, lid, _) in ld_list {
            remap.insert(lid, sval);
            dead_insts.insert(lid);
        }
    }

    if dead_insts.is_empty() {
        return;
    }

    let resolve = |mut v: ValueId| -> ValueId {
        for _ in 0..32 {
            match remap.get(&v) {
                Some(&next) if next != v => v = next,
                _ => break,
            }
        }
        v
    };

    for bb in &mut ssa.blocks {
        for phi in &mut bb.phis {
            for (_, v) in &mut phi.incoming {
                *v = resolve(*v);
            }
        }
        let mut kept = Vec::with_capacity(bb.insts.len());
        for (idx, mut inst) in bb.insts.drain(..).enumerate() {
            if dead_insts.contains(&inst.id) || dead_stores.contains(&(bb.id, idx)) {
                continue;
            }
            inst.op.remap_operands(&remap);
            kept.push(inst);
        }
        bb.insts = kept;
        match &mut bb.term {
            Terminator::Branch { cond, .. } => *cond = resolve(*cond),
            Terminator::Return(Some(v)) => *v = resolve(*v),
            _ => {}
        }
    }
}

fn unwrap_ty(mut ty: &TypeExpr) -> TypeExpr {
    while let TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) = ty {
        ty = inner;
    }
    ty.clone()
}

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    fn new(
        module: &'m SsaLowering<'m>,
        proven_fn: bool,
        par_counter: &'c mut usize,
        ret_ty: TypeExpr,
    ) -> Self {
        Self {
            module,
            proven_fn,
            par_counter,
            extra_workers: Vec::new(),
            blocks: Vec::new(),
            cur_bb: 0,
            next_val: 0,
            val_types: HashMap::new(),
            proven_ops: BTreeSet::new(),
            strictly_lt_max: BTreeSet::new(),
            arena_depth: 0,
            current_ret_ty: unwrap_ty(&ret_ty),
        }
    }

    fn ssa_ty(&self, ty: &TypeExpr) -> SsaType {
        SsaType::from_type_expr_full(ty, self.module)
    }

    fn new_block(&mut self, label: &str) -> BlockId {
        let id = self.blocks.len();
        self.blocks.push(BasicBlock {
            id,
            label: format!("{label}_{id}"),
            phis: Vec::new(),
            insts: Vec::new(),
            term: Terminator::Unreachable,
            preds: Vec::new(),
            succs: Vec::new(),
        });
        id
    }

    fn is_terminated(&self, bb: BlockId) -> bool {
        !matches!(self.blocks[bb].term, Terminator::Unreachable)
            || self.blocks[bb]
                .insts
                .last()
                .is_some_and(|i| matches!(i.op, SsaOp::Trap))
    }

    fn set_term(&mut self, bb: BlockId, term: Terminator) {
        self.blocks[bb].term = term;
    }

    fn emit(&mut self, ssa_ty: SsaType, ty: TypeExpr, op: SsaOp, span: Span) -> ValueId {
        let id = self.next_val;
        self.next_val += 1;
        self.val_types.insert(id, unwrap_ty(&ty));
        self.blocks[self.cur_bb].insts.push(SsaInst {
            id,
            ty: ssa_ty,
            op,
            span,
        });
        id
    }

    fn emit_ty(&mut self, ty: TypeExpr, op: SsaOp, span: Span) -> ValueId {
        let u = unwrap_ty(&ty);
        let st = self.ssa_ty(&u);
        self.emit(st, u, op, span)
    }

    fn val_ty(&self, v: ValueId) -> TypeExpr {
        self.val_types.get(&v).cloned().unwrap_or(TypeExpr::U64)
    }

    fn emit_alloca(&mut self, ty: &TypeExpr, span: Span) -> ValueId {
        let u = unwrap_ty(ty);
        self.emit(
            SsaType::Ptr("__slot".into()),
            TypeExpr::Named("__slot".into()),
            SsaOp::Alloca(u),
            span,
        )
    }

    fn emit_load(&mut self, ptr: ValueId, ty: &TypeExpr, span: Span) -> ValueId {
        let u = unwrap_ty(ty);
        self.emit_ty(u.clone(), SsaOp::Load { ptr, ty: u }, span)
    }

    fn emit_store(&mut self, ptr: ValueId, val: ValueId, span: Span) {
        self.emit_ty(TypeExpr::Unit, SsaOp::Store { ptr, val }, span);
    }

    fn emit_unit(&mut self, span: Span) -> ValueId {
        self.emit_ty(TypeExpr::Unit, SsaOp::ConstUnit, span)
    }

    fn default_val(&mut self, ty: &TypeExpr, span: Span) -> ValueId {
        match unwrap_ty(ty) {
            TypeExpr::U64 => self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(0), span),
            TypeExpr::I64 => self.emit_ty(TypeExpr::I64, SsaOp::ConstInt(0), span),
            TypeExpr::F64 => self.emit_ty(TypeExpr::F64, SsaOp::ConstFloat(0.0), span),
            TypeExpr::Bool => self.emit_ty(TypeExpr::Bool, SsaOp::ConstBool(false), span),
            TypeExpr::Unit => self.emit_unit(span),
            other => {
                let z = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(0), span);
                self.coerce(z, &other, span)
            }
        }
    }

    fn lower_mut_arg_ptr(
        &mut self,
        expr: &Expr,
        env: &BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<(ValueId, TypeExpr), String> {
        match expr {
            Expr::Var(vname, _) => {
                self.strictly_lt_max.remove(vname);
                let slot = env
                    .get(vname)
                    .ok_or_else(|| format!("ssa lower: unknown mut var '{vname}'"))?;
                Ok((slot.ptr, slot.ty.clone()))
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                let (base_ptr, base_ty) = self.lower_mut_arg_ptr(inner, env, span)?;
                let TypeExpr::Named(sname) = base_ty else {
                    return Err(format!(
                        "ssa lower: mut field access '.{field}' requires struct base"
                    ));
                };
                let sdef = self
                    .module
                    .structs
                    .get(sname.as_str())
                    .cloned()
                    .ok_or_else(|| format!("ssa lower: unknown struct '{sname}'"))?;
                let fidx = sdef
                    .fields
                    .iter()
                    .position(|f| &f.name == field)
                    .ok_or_else(|| format!("ssa lower: missing field {sname}.{field}"))?;
                let fty = unwrap_ty(&sdef.fields[fidx].ty);
                let fptr = self.emit(
                    SsaType::Ptr("__slot".into()),
                    TypeExpr::Named("__slot".into()),
                    SsaOp::FieldAddr {
                        ptr: base_ptr,
                        struct_name: sname,
                        field_idx: fidx,
                        field_ty: fty.clone(),
                    },
                    span,
                );
                Ok((fptr, fty))
            }
            _ => Err("ssa lower: mut arg must be a variable or struct field".into()),
        }
    }

    fn coerce(&mut self, val: ValueId, target: &TypeExpr, span: Span) -> ValueId {
        let from = self.val_ty(val);
        let to = unwrap_ty(target);
        if from == to {
            return val;
        }
        self.emit_ty(to.clone(), SsaOp::Coerce { val, to_ty: to }, span)
    }

    fn is_single_ptr_struct(&self, name: &str) -> bool {
        self.module.structs.get(name).is_some_and(|sd| {
            sd.fields.len() == 1 && matches!(&sd.fields[0].ty, TypeExpr::Named(p) if p == "Ptr")
        })
    }

    fn is_capturable_ty(&self, ty: &TypeExpr) -> bool {
        match unwrap_ty(ty) {
            TypeExpr::U64
            | TypeExpr::I64
            | TypeExpr::F64
            | TypeExpr::Bool
            | TypeExpr::Str
            | TypeExpr::Key(_) => true,
            TypeExpr::Named(n) => !self.module.is_aggregate(&n) || self.is_single_ptr_struct(&n),
            _ => false,
        }
    }

    fn invalidate_mutated_in_expr(&mut self, e: &Expr) {
        match e {
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                for a in args {
                    if a.mode == ParamMode::Mut {
                        let mut cur = &a.expr;
                        while let Expr::FieldAccess { expr, .. } = cur {
                            cur = expr;
                        }
                        if let Expr::Var(v, _) = cur {
                            self.strictly_lt_max.remove(v);
                        }
                    }
                    self.invalidate_mutated_in_expr(&a.expr);
                }
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.invalidate_mutated_in_expr(receiver);
                for a in args {
                    if a.mode == ParamMode::Mut {
                        let mut cur = &a.expr;
                        while let Expr::FieldAccess { expr, .. } = cur {
                            cur = expr;
                        }
                        if let Expr::Var(v, _) = cur {
                            self.strictly_lt_max.remove(v);
                        }
                    }
                    self.invalidate_mutated_in_expr(&a.expr);
                }
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.invalidate_mutated_in_expr(expr),
            Expr::Binary { lhs, rhs, .. } => {
                self.invalidate_mutated_in_expr(lhs);
                self.invalidate_mutated_in_expr(rhs);
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.invalidate_mutated_in_expr(cond);
                self.invalidate_mutated_in_block(then_blk);
                self.invalidate_mutated_in_block(else_blk);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.invalidate_mutated_in_expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.invalidate_mutated_in_expr(g);
                    }
                    self.invalidate_mutated_in_expr(&arm.body);
                }
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, fe) in fields {
                    self.invalidate_mutated_in_expr(fe);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(pe) = p {
                        self.invalidate_mutated_in_expr(pe);
                    }
                }
            }
            Expr::VecLit { elems, .. } => {
                for el in elems {
                    self.invalidate_mutated_in_expr(el);
                }
            }
            _ => {}
        }
    }

    fn invalidate_mutated_in_block(&mut self, blk: &Block) {
        for s in &blk.stmts {
            match s {
                Stmt::Let { value, .. } => self.invalidate_mutated_in_expr(value),
                Stmt::Assign { target, value, .. } => {
                    if let LValue::Var(v, _) = target {
                        self.strictly_lt_max.remove(v);
                    }
                    self.invalidate_mutated_in_expr(value);
                }
                Stmt::ExprStmt { expr, .. } => self.invalidate_mutated_in_expr(expr),
                Stmt::Return { value: Some(v), .. } => self.invalidate_mutated_in_expr(v),
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.invalidate_mutated_in_expr(cond);
                    self.invalidate_mutated_in_block(then_blk);
                    if let Some(eb) = else_blk {
                        self.invalidate_mutated_in_block(eb);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.invalidate_mutated_in_expr(cond);
                    self.invalidate_mutated_in_block(body);
                }
                Stmt::ForRange {
                    start, end, body, ..
                }
                | Stmt::ParFor {
                    start, end, body, ..
                } => {
                    self.invalidate_mutated_in_expr(start);
                    self.invalidate_mutated_in_expr(end);
                    self.invalidate_mutated_in_block(body);
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => self.invalidate_mutated_in_block(body),
                _ => {}
            }
        }
        if let Some(t) = &blk.tail {
            self.invalidate_mutated_in_expr(t);
        }
    }

    fn expr_is_strictly_lt_u64_max(&self, e: &Expr) -> bool {
        match e {
            Expr::IntLit(v, _) => *v >= 0 && (*v as u128) < (u64::MAX as u128),
            Expr::Var(n, _) => self.strictly_lt_max.contains(n),
            _ => false,
        }
    }

    fn lower_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<(bool, Option<ValueId>), String> {
        for stmt in &blk.stmts {
            if self.lower_stmt(stmt, env)? {
                return Ok((true, None));
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.lower_expr(tail, env)?;
            Ok((self.is_terminated(self.cur_bb), Some(v)))
        } else {
            Ok((false, None))
        }
    }

    fn lower_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<bool, String> {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let mut v = self.lower_expr(value, env)?;
                let final_ty = if let Some(ann) = ty {
                    let u = unwrap_ty(ann);
                    v = self.coerce(v, &u, *span);
                    u
                } else {
                    self.val_ty(v)
                };
                let slot = self.emit_alloca(&final_ty, *span);
                self.emit_store(slot, v, *span);
                if final_ty == TypeExpr::U64 && self.expr_is_strictly_lt_u64_max(value) {
                    self.strictly_lt_max.insert(name.clone());
                } else {
                    self.strictly_lt_max.remove(name);
                }
                env.insert(
                    name.clone(),
                    VarSlot {
                        ptr: slot,
                        ty: final_ty,
                    },
                );
                Ok(false)
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let rhs = self.lower_expr(value, env)?;
                match target {
                    LValue::Var(vname, _) => {
                        let slot = env
                            .get(vname)
                            .cloned()
                            .ok_or_else(|| format!("ssa lower: unknown var '{vname}'"))?;
                        let new_val = if *op == AssignOp::Assign {
                            self.coerce(rhs, &slot.ty, *span)
                        } else {
                            let cur = self.emit_load(slot.ptr, &slot.ty, *span);
                            let bop = match op {
                                AssignOp::AddAssign => BinOp::Add,
                                AssignOp::SubAssign => BinOp::Sub,
                                AssignOp::Assign => unreachable!(),
                            };
                            let rhs_c = self.coerce(rhs, &slot.ty, *span);
                            let res = self.emit_ty(
                                slot.ty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            );
                            if self.proven_fn {
                                self.proven_ops.insert(res);
                            }
                            res
                        };
                        self.emit_store(slot.ptr, new_val, *span);
                        if *op == AssignOp::Assign
                            && slot.ty == TypeExpr::U64
                            && self.expr_is_strictly_lt_u64_max(value)
                        {
                            self.strictly_lt_max.insert(vname.clone());
                        } else {
                            self.strictly_lt_max.remove(vname);
                        }
                    }
                    LValue::Field { base, field, .. } => {
                        let slot = env
                            .get(base)
                            .cloned()
                            .ok_or_else(|| format!("ssa lower: unknown struct var '{base}'"))?;
                        let TypeExpr::Named(sname) = &slot.ty else {
                            return Err(format!("ssa lower: '{base}' is not a struct"));
                        };
                        let sdef = self
                            .module
                            .structs
                            .get(sname.as_str())
                            .cloned()
                            .ok_or_else(|| format!("ssa lower: unknown struct '{sname}'"))?;
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("ssa lower: missing field {sname}.{field}"))?;
                        let fty = unwrap_ty(&sdef.fields[fidx].ty);
                        let fptr = self.emit(
                            SsaType::Ptr("__slot".into()),
                            TypeExpr::Named("__slot".into()),
                            SsaOp::FieldAddr {
                                ptr: slot.ptr,
                                struct_name: sname.clone(),
                                field_idx: fidx,
                                field_ty: fty.clone(),
                            },
                            *span,
                        );
                        let new_val = if *op == AssignOp::Assign {
                            self.coerce(rhs, &fty, *span)
                        } else {
                            let cur = self.emit_load(fptr, &fty, *span);
                            let bop = match op {
                                AssignOp::AddAssign => BinOp::Add,
                                AssignOp::SubAssign => BinOp::Sub,
                                AssignOp::Assign => unreachable!(),
                            };
                            let rhs_c = self.coerce(rhs, &fty, *span);
                            let res = self.emit_ty(
                                fty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            );
                            if self.proven_fn {
                                self.proven_ops.insert(res);
                            }
                            res
                        };
                        self.emit_store(fptr, new_val, *span);
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        let kv = self.lower_expr(key, env)?;
                        let fty = self
                            .module
                            .tables
                            .get(table.as_str())
                            .and_then(|t| t.fields.iter().find(|f| &f.name == field))
                            .map(|f| unwrap_ty(&f.ty))
                            .unwrap_or(TypeExpr::U64);
                        let new_val = if *op == AssignOp::Assign {
                            self.coerce(rhs, &fty, *span)
                        } else {
                            let cur = self.emit_ty(
                                fty.clone(),
                                SsaOp::TableOp(SsaTableOp::Load {
                                    table: table.clone(),
                                    key: kv,
                                    field: field.clone(),
                                    ty: fty.clone(),
                                }),
                                *span,
                            );
                            let bop = match op {
                                AssignOp::AddAssign => BinOp::Add,
                                AssignOp::SubAssign => BinOp::Sub,
                                AssignOp::Assign => unreachable!(),
                            };
                            let rhs_c = self.coerce(rhs, &fty, *span);
                            let res = self.emit_ty(
                                fty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            );
                            if self.proven_fn {
                                self.proven_ops.insert(res);
                            }
                            res
                        };
                        self.emit_ty(
                            TypeExpr::Unit,
                            SsaOp::TableOp(SsaTableOp::Store {
                                table: table.clone(),
                                key: kv,
                                field: field.clone(),
                                val: new_val,
                                ty: fty,
                            }),
                            *span,
                        );
                    }
                    LValue::Index { .. } => {
                        return Err("ssa lower: unlowered index assignment".into());
                    }
                }
                Ok(false)
            }
            Stmt::Return { value, span } => {
                let rv = if let Some(vexpr) = value {
                    let v = self.lower_expr(vexpr, env)?;
                    let rty = self.current_ret_ty.clone();
                    Some(self.coerce(v, &rty, *span))
                } else if self.current_ret_ty == TypeExpr::Unit {
                    None
                } else {
                    let rty = self.current_ret_ty.clone();
                    Some(self.default_val(&rty, *span))
                };
                for _ in 0..self.arena_depth {
                    self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::RuntimeCall {
                            callee: "axiom_arena_exit".into(),
                            args: Vec::new(),
                        },
                        *span,
                    );
                }
                self.set_term(self.cur_bb, Terminator::Return(rv));
                Ok(true)
            }
            Stmt::Fail { span, .. } => {
                self.emit_ty(TypeExpr::Unit, SsaOp::Trap, *span);
                self.set_term(self.cur_bb, Terminator::Unreachable);
                Ok(true)
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.lower_expr(cond, env)?;
                let before_lt = self.strictly_lt_max.clone();
                let then_bb = self.new_block("if_then");
                let else_bb = self.new_block("if_else");
                let end_bb = self.new_block("if_end");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: c,
                        then_bb,
                        else_bb,
                    },
                );

                self.cur_bb = then_bb;
                let mut t_env = env.clone();
                let (t_term, _) = self.lower_block(then_blk, &mut t_env)?;
                if !t_term && !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                }
                let after_then_lt = self.strictly_lt_max.clone();

                self.cur_bb = else_bb;
                self.strictly_lt_max = before_lt.clone();
                let e_term = if let Some(eb) = else_blk {
                    let mut e_env = env.clone();
                    let (et, _) = self.lower_block(eb, &mut e_env)?;
                    et
                } else {
                    false
                };
                if !e_term && !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                }
                let after_else_lt = self.strictly_lt_max.clone();

                self.strictly_lt_max = match (t_term, e_term) {
                    (false, false) => after_then_lt
                        .intersection(&after_else_lt)
                        .filter(|k| env.contains_key(*k))
                        .cloned()
                        .collect(),
                    (false, true) => after_then_lt
                        .into_iter()
                        .filter(|k| env.contains_key(k))
                        .collect(),
                    (true, false) => after_else_lt
                        .into_iter()
                        .filter(|k| env.contains_key(k))
                        .collect(),
                    (true, true) => BTreeSet::new(),
                };
                for s in &then_blk.stmts {
                    if let Stmt::Let { name, .. } = s {
                        if !before_lt.contains(name) {
                            self.strictly_lt_max.remove(name);
                        }
                    }
                }
                if let Some(eb) = else_blk {
                    for s in &eb.stmts {
                        if let Stmt::Let { name, .. } = s {
                            if !before_lt.contains(name) {
                                self.strictly_lt_max.remove(name);
                            }
                        }
                    }
                }

                if t_term && e_term {
                    self.cur_bb = end_bb;
                    Ok(true)
                } else {
                    self.cur_bb = end_bb;
                    Ok(false)
                }
            }
            Stmt::While { cond, body, .. } => {
                self.invalidate_mutated_in_expr(cond);
                self.invalidate_mutated_in_block(body);
                let before_lt = self.strictly_lt_max.clone();

                let cond_bb = self.new_block("while_cond");
                let body_bb = self.new_block("while_body");
                let end_bb = self.new_block("while_end");
                self.set_term(self.cur_bb, Terminator::Jump(cond_bb));

                self.cur_bb = cond_bb;
                let c = self.lower_expr(cond, env)?;
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: c,
                        then_bb: body_bb,
                        else_bb: end_bb,
                    },
                );

                self.cur_bb = body_bb;
                let mut b_env = env.clone();
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                if !b_term && !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }

                self.strictly_lt_max = before_lt;
                self.cur_bb = end_bb;
                Ok(false)
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
            } => {
                let sv0 = self.lower_expr(start, env)?;
                let ev0 = self.lower_expr(end, env)?;
                let idx_ty = if matches!(self.val_ty(sv0), TypeExpr::I64)
                    || matches!(self.val_ty(ev0), TypeExpr::I64)
                {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                let sv = self.coerce(sv0, &idx_ty, *span);
                let ev = self.coerce(ev0, &idx_ty, *span);
                let iv_slot = self.emit_alloca(&idx_ty, *span);
                self.emit_store(iv_slot, sv, *span);

                self.invalidate_mutated_in_block(body);
                let before_lt = self.strictly_lt_max.clone();

                let cond_bb = self.new_block("for_cond");
                let body_bb = self.new_block("for_body");
                let end_bb = self.new_block("for_end");
                self.set_term(self.cur_bb, Terminator::Jump(cond_bb));

                self.cur_bb = cond_bb;
                let cur = self.emit_load(iv_slot, &idx_ty, *span);
                let cmp = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: BinOp::Lt,
                        lhs: cur,
                        rhs: ev,
                    },
                    *span,
                );
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp,
                        then_bb: body_bb,
                        else_bb: end_bb,
                    },
                );

                self.cur_bb = body_bb;
                let mut b_env = env.clone();
                b_env.insert(
                    var.clone(),
                    VarSlot {
                        ptr: iv_slot,
                        ty: idx_ty.clone(),
                    },
                );
                if idx_ty == TypeExpr::U64 {
                    self.strictly_lt_max.insert(var.clone());
                } else {
                    self.strictly_lt_max.remove(var);
                }
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                self.strictly_lt_max = before_lt;
                if !b_term && !self.is_terminated(self.cur_bb) {
                    let cur2 = self.emit_load(iv_slot, &idx_ty, *span);
                    let one = self.emit_ty(idx_ty.clone(), SsaOp::ConstInt(1), *span);
                    let next = self.emit_ty(
                        idx_ty.clone(),
                        SsaOp::BinOp {
                            op: BinOp::Add,
                            lhs: cur2,
                            rhs: one,
                        },
                        *span,
                    );
                    self.proven_ops.insert(next);
                    self.emit_store(iv_slot, next, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }

                self.cur_bb = end_bb;
                Ok(false)
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                span,
            } => {
                let sv = self.lower_expr(start, env)?;
                let ev = self.lower_expr(end, env)?;
                let sv = self.coerce(sv, &TypeExpr::U64, *span);
                let ev = self.coerce(ev, &TypeExpr::U64, *span);

                let mut captured: Vec<(String, TypeExpr, ValueId)> = Vec::new();
                for (name, slot) in env.iter() {
                    if name != var && self.is_capturable_ty(&slot.ty) {
                        let v = self.emit_load(slot.ptr, &slot.ty, *span);
                        captured.push((name.clone(), slot.ty.clone(), v));
                    }
                }
                *self.par_counter += 1;
                let wname = format!("__axiom_parfor_{}", *self.par_counter);
                let worker = self.build_par_for_worker(
                    &wname,
                    var,
                    &captured
                        .iter()
                        .map(|(n, t, _)| (n.clone(), t.clone()))
                        .collect::<Vec<_>>(),
                    body,
                    *span,
                )?;
                self.extra_workers.push(worker);
                self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::ParForCall {
                        start: sv,
                        end: ev,
                        worker: wname,
                        captures: captured.into_iter().map(|(_, _, v)| v).collect(),
                    },
                    *span,
                );
                Ok(false)
            }
            Stmt::Parallel { body, span } => {
                let can_outline = body.stmts.len() >= 2
                    && body.stmts.len() <= 16
                    && body.stmts.iter().all(|s| {
                        !matches!(
                            s,
                            Stmt::Let { .. }
                                | Stmt::Return { .. }
                                | Stmt::Fail { .. }
                                | Stmt::Assign {
                                    target: LValue::Var(_, _) | LValue::Field { .. },
                                    ..
                                }
                        )
                    });
                if !can_outline {
                    let (term, _) = self.lower_block(body, env)?;
                    return Ok(term);
                }
                let mut captured: Vec<(String, TypeExpr, ValueId)> = Vec::new();
                for (name, slot) in env.iter() {
                    if self.is_capturable_ty(&slot.ty) {
                        let v = self.emit_load(slot.ptr, &slot.ty, *span);
                        captured.push((name.clone(), slot.ty.clone(), v));
                    }
                }
                let cap_meta: Vec<(String, TypeExpr)> = captured
                    .iter()
                    .map(|(n, t, _)| (n.clone(), t.clone()))
                    .collect();
                let mut workers = Vec::with_capacity(body.stmts.len());
                for stmt in &body.stmts {
                    *self.par_counter += 1;
                    let tname = format!("__axiom_partask_{}", *self.par_counter);
                    let single = Block {
                        stmts: vec![stmt.clone()],
                        tail: None,
                        span: body.span,
                    };
                    let worker = self.build_ctx_worker(
                        &tname,
                        SsaWorkerKind::ParTask,
                        &cap_meta,
                        &single,
                        *span,
                    )?;
                    self.extra_workers.push(worker);
                    workers.push(tname);
                }
                self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::ParallelCall {
                        workers,
                        captures: captured.into_iter().map(|(_, _, v)| v).collect(),
                    },
                    *span,
                );
                Ok(false)
            }
            Stmt::Spawn { body, span } => {
                let mut captured: Vec<(String, TypeExpr, ValueId)> = Vec::new();
                for (name, slot) in env.iter() {
                    if self.is_capturable_ty(&slot.ty) {
                        let v = self.emit_load(slot.ptr, &slot.ty, *span);
                        captured.push((name.clone(), slot.ty.clone(), v));
                    }
                }
                let cap_meta: Vec<(String, TypeExpr)> = captured
                    .iter()
                    .map(|(n, t, _)| (n.clone(), t.clone()))
                    .collect();
                *self.par_counter += 1;
                let wname = format!("__axiom_spawn_{}", *self.par_counter);
                let worker =
                    self.build_ctx_worker(&wname, SsaWorkerKind::Spawn, &cap_meta, body, *span)?;
                self.extra_workers.push(worker);
                self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::SpawnCall {
                        worker: wname,
                        captures: captured.into_iter().map(|(_, _, v)| v).collect(),
                    },
                    *span,
                );
                Ok(false)
            }
            Stmt::ForIn { .. } => Err("ssa lower: unlowered `for-in`".into()),
            Stmt::Arena { body, span } => {
                self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::RuntimeCall {
                        callee: "axiom_arena_enter".into(),
                        args: Vec::new(),
                    },
                    *span,
                );
                self.arena_depth += 1;
                let before_lt = self.strictly_lt_max.clone();
                let mut aenv = env.clone();
                let (term, _) = self.lower_block(body, &mut aenv)?;
                self.strictly_lt_max = before_lt;
                self.invalidate_mutated_in_block(body);
                self.arena_depth -= 1;
                if !term && !self.is_terminated(self.cur_bb) {
                    self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::RuntimeCall {
                            callee: "axiom_arena_exit".into(),
                            args: Vec::new(),
                        },
                        *span,
                    );
                }
                Ok(term)
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.lower_expr(expr, env)?;
                Ok(false)
            }
        }
    }

    fn build_par_for_worker(
        &mut self,
        wname: &str,
        var: &str,
        captured: &[(String, TypeExpr)],
        body: &Block,
        span: Span,
    ) -> Result<SsaFn, String> {
        let mut sub = self.spawn_sub_ctx(TypeExpr::Unit);
        let entry = sub.new_block("entry");
        sub.cur_bb = entry;
        let lo = sub.emit_ty(TypeExpr::U64, SsaOp::Param(0, "lo".into()), span);
        let hi = sub.emit_ty(TypeExpr::U64, SsaOp::Param(1, "hi".into()), span);
        let ctx_ptr = sub.emit(
            SsaType::Ptr("Ctx".into()),
            TypeExpr::Named("Ctx".into()),
            SsaOp::Param(2, "ctx".into()),
            span,
        );
        let mut wenv = BTreeMap::new();
        for (idx, (name, ty)) in captured.iter().enumerate() {
            let v = sub.emit_ty(
                ty.clone(),
                SsaOp::CtxLoad {
                    ctx_ptr,
                    idx,
                    ty: ty.clone(),
                },
                span,
            );
            let slot = sub.emit_alloca(ty, span);
            sub.emit_store(slot, v, span);
            wenv.insert(
                name.clone(),
                VarSlot {
                    ptr: slot,
                    ty: ty.clone(),
                },
            );
        }
        let iv_slot = sub.emit_alloca(&TypeExpr::U64, span);
        sub.emit_store(iv_slot, lo, span);
        let cond_bb = sub.new_block("pf_cond");
        let body_bb = sub.new_block("pf_body");
        let end_bb = sub.new_block("pf_end");
        sub.set_term(sub.cur_bb, Terminator::Jump(cond_bb));

        sub.cur_bb = cond_bb;
        let cur = sub.emit_load(iv_slot, &TypeExpr::U64, span);
        let cmp = sub.emit_ty(
            TypeExpr::Bool,
            SsaOp::BinOp {
                op: BinOp::Lt,
                lhs: cur,
                rhs: hi,
            },
            span,
        );
        sub.set_term(
            sub.cur_bb,
            Terminator::Branch {
                cond: cmp,
                then_bb: body_bb,
                else_bb: end_bb,
            },
        );

        sub.cur_bb = body_bb;
        wenv.insert(
            var.to_string(),
            VarSlot {
                ptr: iv_slot,
                ty: TypeExpr::U64,
            },
        );
        let (b_term, _) = sub.lower_block(body, &mut wenv)?;
        if !b_term && !sub.is_terminated(sub.cur_bb) {
            let cur2 = sub.emit_load(iv_slot, &TypeExpr::U64, span);
            let one = sub.emit_ty(TypeExpr::U64, SsaOp::ConstInt(1), span);
            let next = sub.emit_ty(
                TypeExpr::U64,
                SsaOp::BinOp {
                    op: BinOp::Add,
                    lhs: cur2,
                    rhs: one,
                },
                span,
            );
            sub.proven_ops.insert(next);
            sub.emit_store(iv_slot, next, span);
            sub.set_term(sub.cur_bb, Terminator::Jump(cond_bb));
        }
        sub.cur_bb = end_bb;
        sub.set_term(end_bb, Terminator::Return(None));

        let extra = std::mem::take(&mut sub.extra_workers);
        let mut ssa = SsaFn {
            name: wname.to_string(),
            params: vec![
                ("lo".into(), SsaType::U64, lo),
                ("hi".into(), SsaType::U64, hi),
                ("ctx".into(), SsaType::Ptr("Ctx".into()), ctx_ptr),
            ],
            ret_ty: SsaType::Unit,
            blocks: sub.blocks,
            entry,
            next_val: sub.next_val,
            idom: Vec::new(),
            dom_children: Vec::new(),
            dom_frontiers: Vec::new(),
            region: Region::Block(entry),
            stats: SsaOptStats::default(),
            modified: false,
            has_early_return: false,
            var_types: BTreeMap::new(),
            is_full_ssa: true,
            param_modes: vec![ParamMode::Read, ParamMode::Read, ParamMode::Read],
            proven_ops: sub.proven_ops,
            worker_kind: Some(SsaWorkerKind::ParFor),
        };
        ssa.rebuild_cfg_edges();
        ssa.compute_dominators();
        self.extra_workers.extend(extra);
        Ok(ssa)
    }

    fn build_ctx_worker(
        &mut self,
        wname: &str,
        kind: SsaWorkerKind,
        captured: &[(String, TypeExpr)],
        body: &Block,
        span: Span,
    ) -> Result<SsaFn, String> {
        let mut sub = self.spawn_sub_ctx(TypeExpr::Unit);
        let entry = sub.new_block("entry");
        sub.cur_bb = entry;
        let ctx_ptr = sub.emit(
            SsaType::Ptr("Ctx".into()),
            TypeExpr::Named("Ctx".into()),
            SsaOp::Param(0, "ctx".into()),
            span,
        );
        let mut wenv = BTreeMap::new();
        for (idx, (name, ty)) in captured.iter().enumerate() {
            let v = sub.emit_ty(
                ty.clone(),
                SsaOp::CtxLoad {
                    ctx_ptr,
                    idx,
                    ty: ty.clone(),
                },
                span,
            );
            let slot = sub.emit_alloca(ty, span);
            sub.emit_store(slot, v, span);
            wenv.insert(
                name.clone(),
                VarSlot {
                    ptr: slot,
                    ty: ty.clone(),
                },
            );
        }
        if kind == SsaWorkerKind::Spawn && !captured.is_empty() {
            sub.emit_ty(
                TypeExpr::Unit,
                SsaOp::RuntimeCall {
                    callee: "free".into(),
                    args: vec![(ParamMode::Read, ctx_ptr)],
                },
                span,
            );
        }
        let (term, _) = sub.lower_block(body, &mut wenv)?;
        if !term && !sub.is_terminated(sub.cur_bb) {
            sub.set_term(sub.cur_bb, Terminator::Return(None));
        }

        let extra = std::mem::take(&mut sub.extra_workers);
        let mut ssa = SsaFn {
            name: wname.to_string(),
            params: vec![("ctx".into(), SsaType::Ptr("Ctx".into()), ctx_ptr)],
            ret_ty: SsaType::Unit,
            blocks: sub.blocks,
            entry,
            next_val: sub.next_val,
            idom: Vec::new(),
            dom_children: Vec::new(),
            dom_frontiers: Vec::new(),
            region: Region::Block(entry),
            stats: SsaOptStats::default(),
            modified: false,
            has_early_return: false,
            var_types: BTreeMap::new(),
            is_full_ssa: true,
            param_modes: vec![ParamMode::Read],
            proven_ops: sub.proven_ops,
            worker_kind: Some(kind),
        };
        ssa.rebuild_cfg_edges();
        ssa.compute_dominators();
        self.extra_workers.extend(extra);
        Ok(ssa)
    }

    fn spawn_sub_ctx(&mut self, ret_ty: TypeExpr) -> FullLowerCtx<'m, '_> {
        FullLowerCtx {
            module: self.module,
            proven_fn: self.proven_fn,
            par_counter: self.par_counter,
            extra_workers: Vec::new(),
            blocks: Vec::new(),
            cur_bb: 0,
            next_val: 0,
            val_types: HashMap::new(),
            proven_ops: BTreeSet::new(),
            strictly_lt_max: BTreeSet::new(),
            arena_depth: 0,
            current_ret_ty: ret_ty,
        }
    }

    fn lower_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<ValueId, String> {
        match expr {
            Expr::IntLit(v, span) => {
                let ty = if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                };
                Ok(self.emit_ty(ty, SsaOp::ConstInt(*v), *span))
            }
            Expr::FloatLit(bits, span) => Ok(self.emit_ty(
                TypeExpr::F64,
                SsaOp::ConstFloat(f64::from_bits(*bits)),
                *span,
            )),
            Expr::BoolLit(b, span) => Ok(self.emit_ty(TypeExpr::Bool, SsaOp::ConstBool(*b), *span)),
            Expr::StrLit(s, span) => {
                Ok(self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(s.clone()), *span))
            }
            Expr::UnitLit(span) => Ok(self.emit_unit(*span)),
            Expr::Var(name, span) => {
                if let Some(slot) = env.get(name).cloned() {
                    Ok(self.emit_load(slot.ptr, &slot.ty, *span))
                } else if self.module.fns.contains_key(name.as_str()) {
                    Ok(self.emit_ty(
                        TypeExpr::Named("HttpHandler".into()),
                        SsaOp::FnAddr(name.clone()),
                        *span,
                    ))
                } else {
                    Err(format!("ssa lower: unknown var '{name}'"))
                }
            }
            Expr::Unary {
                op,
                expr: inner,
                span,
            } => {
                let v = self.lower_expr(inner, env)?;
                let vty = self.val_ty(v);
                let rty = match op {
                    UnaryOp::Not => TypeExpr::Bool,
                    UnaryOp::Neg if vty == TypeExpr::F64 => TypeExpr::F64,
                    UnaryOp::Neg => TypeExpr::I64,
                };
                Ok(self.emit_ty(rty, SsaOp::UnaryOp { op: *op, val: v }, *span))
            }
            Expr::Binary { op, lhs, rhs, span } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let res_slot = self.emit_alloca(&TypeExpr::Bool, *span);
                    let lv = self.lower_expr(lhs, env)?;
                    let lv = self.coerce(lv, &TypeExpr::Bool, *span);
                    self.emit_store(res_slot, lv, *span);
                    let rhs_bb = self.new_block("sc_rhs");
                    let end_bb = self.new_block("sc_end");
                    if *op == BinOp::And {
                        self.set_term(
                            self.cur_bb,
                            Terminator::Branch {
                                cond: lv,
                                then_bb: rhs_bb,
                                else_bb: end_bb,
                            },
                        );
                    } else {
                        self.set_term(
                            self.cur_bb,
                            Terminator::Branch {
                                cond: lv,
                                then_bb: end_bb,
                                else_bb: rhs_bb,
                            },
                        );
                    }
                    self.cur_bb = rhs_bb;
                    let rv = self.lower_expr(rhs, env)?;
                    let rv = self.coerce(rv, &TypeExpr::Bool, *span);
                    self.emit_store(res_slot, rv, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                    self.cur_bb = end_bb;
                    return Ok(self.emit_load(res_slot, &TypeExpr::Bool, *span));
                }
                let l = self.lower_expr(lhs, env)?;
                let r = self.lower_expr(rhs, env)?;
                let lty = self.val_ty(l);
                let rty = self.val_ty(r);
                if (lty == TypeExpr::Str || rty == TypeExpr::Str)
                    && matches!(op, BinOp::Eq | BinOp::Ne)
                {
                    let eq = self.emit_rt_bool_i64("axiom_str_eq", &[l, r], *span);
                    if *op == BinOp::Ne {
                        return Ok(self.emit_ty(
                            TypeExpr::Bool,
                            SsaOp::UnaryOp {
                                op: UnaryOp::Not,
                                val: eq,
                            },
                            *span,
                        ));
                    }
                    return Ok(eq);
                }
                let out_ty = match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        TypeExpr::Bool
                    }
                    _ if lty == TypeExpr::F64 || rty == TypeExpr::F64 => TypeExpr::F64,
                    _ if lty == TypeExpr::I64 || rty == TypeExpr::I64 => TypeExpr::I64,
                    _ => TypeExpr::U64,
                };
                let (l, r) = if lty == TypeExpr::F64 && rty != TypeExpr::F64 {
                    (l, self.coerce(r, &TypeExpr::F64, *span))
                } else if rty == TypeExpr::F64 && lty != TypeExpr::F64 {
                    (self.coerce(l, &TypeExpr::F64, *span), r)
                } else if matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                ) {
                    if lty == TypeExpr::Bool && rty != TypeExpr::Bool {
                        (l, self.coerce(r, &TypeExpr::Bool, *span))
                    } else if rty == TypeExpr::Bool && lty != TypeExpr::Bool {
                        (self.coerce(l, &TypeExpr::Bool, *span), r)
                    } else {
                        (l, r)
                    }
                } else {
                    (l, r)
                };
                let id = self.emit_ty(
                    out_ty,
                    SsaOp::BinOp {
                        op: *op,
                        lhs: l,
                        rhs: r,
                    },
                    *span,
                );
                let no_ovf = self.proven_fn
                    || matches!(op, BinOp::Add)
                        && self.expr_is_strictly_lt_u64_max(lhs)
                        && matches!(rhs.as_ref(), Expr::IntLit(1, _));
                if no_ovf {
                    self.proven_ops.insert(id);
                }
                Ok(id)
            }
            Expr::FieldAccess {
                expr: inner,
                field,
                span,
            } => {
                if let Expr::TableIndex { table, key, .. } = inner.as_ref() {
                    let kv = self.lower_expr(key, env)?;
                    let fty = self
                        .module
                        .tables
                        .get(table.as_str())
                        .and_then(|t| t.fields.iter().find(|f| &f.name == field))
                        .map(|f| unwrap_ty(&f.ty))
                        .unwrap_or(TypeExpr::U64);
                    return Ok(self.emit_ty(
                        fty.clone(),
                        SsaOp::TableOp(SsaTableOp::Load {
                            table: table.clone(),
                            key: kv,
                            field: field.clone(),
                            ty: fty,
                        }),
                        *span,
                    ));
                }
                let base = self.lower_expr(inner, env)?;
                let bty = self.val_ty(base);
                match bty {
                    TypeExpr::Named(sname) => {
                        let sdef = self
                            .module
                            .structs
                            .get(sname.as_str())
                            .cloned()
                            .ok_or_else(|| format!("ssa lower: unknown struct '{sname}'"))?;
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("ssa lower: missing field {sname}.{field}"))?;
                        let fty = unwrap_ty(&sdef.fields[fidx].ty);
                        Ok(self.emit_ty(
                            fty,
                            SsaOp::FieldGet {
                                base,
                                struct_name: sname,
                                field_idx: fidx,
                            },
                            *span,
                        ))
                    }
                    TypeExpr::Typestate(ts_name, var_name) => {
                        let ts = *self
                            .module
                            .typestates
                            .get(ts_name.as_str())
                            .ok_or_else(|| format!("ssa lower: unknown typestate '{ts_name}'"))?;
                        let vidx = ts
                            .variants
                            .iter()
                            .position(|v| v.name == var_name)
                            .ok_or_else(|| {
                                format!("ssa lower: missing variant {ts_name}<{var_name}>")
                            })?;
                        let vdef = &ts.variants[vidx];
                        let fidx = vdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| {
                                format!("ssa lower: missing field {ts_name}<{var_name}>.{field}")
                            })?;
                        let fty = unwrap_ty(&vdef.fields[fidx].ty);
                        Ok(self.emit_ty(
                            fty.clone(),
                            SsaOp::VariantField {
                                base,
                                typestate: ts_name,
                                variant_idx: vidx,
                                field_idx: fidx,
                                field_ty: fty,
                            },
                            *span,
                        ))
                    }
                    other => Err(format!("ssa lower: field access on {:?}", other)),
                }
            }
            Expr::StructLit { name, fields, span } => {
                let sdef = self
                    .module
                    .structs
                    .get(name.as_str())
                    .cloned()
                    .ok_or_else(|| format!("ssa lower: unknown struct '{name}'"))?;
                let mut fvals = Vec::with_capacity(sdef.fields.len());
                for fdef in &sdef.fields {
                    let fexpr = fields
                        .iter()
                        .find(|(k, _)| k == &fdef.name)
                        .map(|(_, e)| e)
                        .ok_or_else(|| {
                            format!("ssa lower: missing field {}.{}", name, fdef.name)
                        })?;
                    let fv = self.lower_expr(fexpr, env)?;
                    let cv = self.coerce(fv, &fdef.ty, *span);
                    fvals.push(cv);
                }
                Ok(self.emit_ty(
                    TypeExpr::Named(name.clone()),
                    SsaOp::StructInit {
                        name: name.clone(),
                        fields: fvals,
                    },
                    *span,
                ))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                span,
            } => {
                let ts = self
                    .module
                    .typestates
                    .get(typestate.as_str())
                    .cloned()
                    .ok_or_else(|| format!("ssa lower: unknown typestate '{typestate}'"))?;
                let vidx = ts
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("ssa lower: missing variant {typestate}.{variant}"))?;
                let vdef = &ts.variants[vidx];
                let mut fvals = Vec::with_capacity(vdef.fields.len());
                for fdef in &vdef.fields {
                    if let Some((_, fexpr)) = fields.iter().find(|(k, _)| k == &fdef.name) {
                        let fv = self.lower_expr(fexpr, env)?;
                        let cv = self.coerce(fv, &fdef.ty, *span);
                        fvals.push(cv);
                    } else {
                        fvals.push(self.default_val(&fdef.ty, *span));
                    }
                }
                Ok(self.emit_ty(
                    TypeExpr::Typestate(typestate.clone(), variant.clone()),
                    SsaOp::VariantInit {
                        typestate: typestate.clone(),
                        variant_idx: vidx,
                        fields: fvals,
                    },
                    *span,
                ))
            }
            Expr::Call { callee, args, span } => {
                if (callee == "secret" || callee == "taint") && args.len() == 1 {
                    return self.lower_expr(&args[0].expr, env);
                }
                if callee == "assert" && args.len() == 1 {
                    let c = self.lower_expr(&args[0].expr, env)?;
                    let c = self.coerce(c, &TypeExpr::Bool, *span);
                    self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond: c }, *span);
                    return Ok(self.emit_unit(*span));
                }
                if callee == "assert_eq" && args.len() == 2 {
                    let a = self.lower_expr(&args[0].expr, env)?;
                    let b = self.lower_expr(&args[1].expr, env)?;
                    let cmp = self.emit_ty(
                        TypeExpr::Bool,
                        SsaOp::BinOp {
                            op: BinOp::Eq,
                            lhs: a,
                            rhs: b,
                        },
                        *span,
                    );
                    self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond: cmp }, *span);
                    return Ok(self.emit_unit(*span));
                }
                if let Some(&ef) = self.module.extern_fns.get(callee.as_str()) {
                    let mut cargs = Vec::with_capacity(args.len());
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        let v = self.lower_expr(&arg.expr, env)?;
                        let cv = self.coerce(v, &param.ty, *span);
                        cargs.push(cv);
                    }
                    let rty = unwrap_ty(&ef.ret_ty);
                    return Ok(self.emit_ty(
                        rty.clone(),
                        SsaOp::ExternCall {
                            callee: ef.name.clone(),
                            args: cargs,
                            ret_ty: rty,
                        },
                        *span,
                    ));
                }
                let target = *self
                    .module
                    .fns
                    .get(callee.as_str())
                    .ok_or_else(|| format!("ssa lower: unknown fn '{callee}'"))?;
                let mut cargs = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(target.params.iter()) {
                    if param.mode == ParamMode::Mut {
                        let (mptr, _) = self.lower_mut_arg_ptr(&arg.expr, env, *span)?;
                        cargs.push((ParamMode::Mut, mptr));
                    } else {
                        let v = self.lower_expr(&arg.expr, env)?;
                        let cv = self.coerce(v, &param.ty, *span);
                        cargs.push((param.mode, cv));
                    }
                }
                let rty = unwrap_ty(&target.ret_ty);
                Ok(self.emit_ty(
                    rty,
                    SsaOp::Call {
                        callee: callee.clone(),
                        args: cargs,
                        pure: self.module.is_pure(callee),
                    },
                    *span,
                ))
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => self.lower_method_call(receiver, method, args, *span, env),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                span,
            } => {
                let h = self.lower_expr(receiver, env)?;
                let h_ty = self.val_ty(h);
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.lower_expr(&a.expr, env)?);
                }
                self.lower_instance_method(h, &h_ty, "__field", method, &eval_args, *span)
            }
            Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. } => self.lower_expr(inner, env),
            Expr::TierRpc { body, span, .. } => {
                let (_, tail) = self.lower_block(body, env)?;
                Ok(tail.unwrap_or_else(|| self.emit_unit(*span)))
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                if matches!(cond.as_ref(), Expr::BoolLit(true, _))
                    && else_blk.stmts.is_empty()
                    && else_blk.tail.is_none()
                {
                    let mut t_env = env.clone();
                    let (_, tv) = self.lower_block(then_blk, &mut t_env)?;
                    return Ok(tv.unwrap_or_else(|| self.emit_unit(*span)));
                }
                let c = self.lower_expr(cond, env)?;
                let c = self.coerce(c, &TypeExpr::Bool, *span);
                let then_bb = self.new_block("ife_t");
                let else_bb = self.new_block("ife_e");
                let end_bb = self.new_block("ife_end");
                let alloc_bb = self.cur_bb;
                self.set_term(
                    alloc_bb,
                    Terminator::Branch {
                        cond: c,
                        then_bb,
                        else_bb,
                    },
                );

                let before_lt = self.strictly_lt_max.clone();
                self.cur_bb = then_bb;
                let mut t_env = env.clone();
                let (t_term, tv) = self.lower_block(then_blk, &mut t_env)?;
                let then_end_bb = self.cur_bb;

                self.cur_bb = else_bb;
                self.strictly_lt_max = before_lt.clone();
                let mut e_env = env.clone();
                let (e_term, ev) = self.lower_block(else_blk, &mut e_env)?;
                let else_end_bb = self.cur_bb;
                self.strictly_lt_max = before_lt;
                self.invalidate_mutated_in_block(then_blk);
                self.invalidate_mutated_in_block(else_blk);

                let then_div = t_term || block_always_terminates(then_blk);
                let else_div = e_term || block_always_terminates(else_blk);
                let mut res_ty: Option<TypeExpr> = None;
                if !then_div {
                    if let Some(v) = tv {
                        res_ty = Some(join_branch_ty(res_ty, self.val_ty(v)));
                    }
                }
                if !else_div {
                    if let Some(v) = ev {
                        res_ty = Some(join_branch_ty(res_ty, self.val_ty(v)));
                    }
                }
                let res_ty = res_ty.unwrap_or(TypeExpr::U64);

                // Emit alloca at end of `alloc_bb` (before its branch terminator)
                let saved_bb = self.cur_bb;
                self.cur_bb = alloc_bb;
                let res_slot = self.emit_alloca(&res_ty, *span);

                if !then_div && !self.is_terminated(then_end_bb) {
                    self.cur_bb = then_end_bb;
                    let tv_id = tv.unwrap_or_else(|| self.default_val(&res_ty, *span));
                    let tc = self.coerce(tv_id, &res_ty, *span);
                    self.emit_store(res_slot, tc, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                }
                if !else_div && !self.is_terminated(else_end_bb) {
                    self.cur_bb = else_end_bb;
                    let ev_id = ev.unwrap_or_else(|| self.default_val(&res_ty, *span));
                    let ec = self.coerce(ev_id, &res_ty, *span);
                    self.emit_store(res_slot, ec, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                }
                let _ = saved_bb;
                self.cur_bb = end_bb;
                Ok(self.emit_load(res_slot, &res_ty, *span))
            }
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => {
                let sv = self.lower_expr(scrutinee, env)?;
                let sv_ty = self.val_ty(sv);
                let union_ts = if let TypeExpr::Union(alts) = &sv_ty {
                    alts.iter().find_map(|a| match a {
                        TypeExpr::Typestate(n, _) => Some(n.clone()),
                        TypeExpr::Named(n) if self.module.typestates.contains_key(n.as_str()) => {
                            Some(n.clone())
                        }
                        _ => None,
                    })
                } else {
                    None
                };
                let discr = match &sv_ty {
                    TypeExpr::Named(n) if self.module.typestates.contains_key(n.as_str()) => self
                        .emit_ty(
                            TypeExpr::U64,
                            SsaOp::VariantTag {
                                base: sv,
                                typestate: n.clone(),
                            },
                            *span,
                        ),
                    TypeExpr::Typestate(n, _) => self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::VariantTag {
                            base: sv,
                            typestate: n.clone(),
                        },
                        *span,
                    ),
                    TypeExpr::Union(_) if union_ts.is_some() => self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::VariantTag {
                            base: sv,
                            typestate: union_ts.unwrap(),
                        },
                        *span,
                    ),
                    TypeExpr::Bool => self.coerce(sv, &TypeExpr::U64, *span),
                    _ => sv,
                };
                let alloc_bb = self.cur_bb;
                let end_bb = self.new_block("match_end");
                let mut arm_results: Vec<(BlockId, ValueId)> = Vec::new();
                let mut res_ty: Option<TypeExpr> = None;
                let before_lt = self.strictly_lt_max.clone();

                for arm in arms {
                    self.strictly_lt_max = before_lt.clone();
                    let body_bb = self.new_block("match_arm");
                    let next_bb = self.new_block("match_next");
                    let mut arm_env = env.clone();
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                            self.cur_bb = body_bb;
                        }
                        Pattern::Bind(bname) => {
                            self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                            self.cur_bb = body_bb;
                            let bslot = self.emit_alloca(&sv_ty, arm.span);
                            self.emit_store(bslot, sv, arm.span);
                            arm_env.insert(
                                bname.clone(),
                                VarSlot {
                                    ptr: bslot,
                                    ty: sv_ty.clone(),
                                },
                            );
                        }
                        Pattern::Int(n) => {
                            let c_lit = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(*n), arm.span);
                            let cmp = self.emit_ty(
                                TypeExpr::Bool,
                                SsaOp::BinOp {
                                    op: BinOp::Eq,
                                    lhs: discr,
                                    rhs: c_lit,
                                },
                                arm.span,
                            );
                            self.set_term(
                                self.cur_bb,
                                Terminator::Branch {
                                    cond: cmp,
                                    then_bb: body_bb,
                                    else_bb: next_bb,
                                },
                            );
                            self.cur_bb = body_bb;
                        }
                        Pattern::Bool(b) => {
                            let c_lit = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::ConstInt(if *b { 1 } else { 0 }),
                                arm.span,
                            );
                            let cmp = self.emit_ty(
                                TypeExpr::Bool,
                                SsaOp::BinOp {
                                    op: BinOp::Eq,
                                    lhs: discr,
                                    rhs: c_lit,
                                },
                                arm.span,
                            );
                            self.set_term(
                                self.cur_bb,
                                Terminator::Branch {
                                    cond: cmp,
                                    then_bb: body_bb,
                                    else_bb: next_bb,
                                },
                            );
                            self.cur_bb = body_bb;
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            let ts = *self.module.typestates.get(typestate.as_str()).ok_or_else(
                                || format!("ssa lower: unknown enum/typestate {typestate}"),
                            )?;
                            let vidx = ts
                                .variants
                                .iter()
                                .position(|v| &v.name == variant)
                                .ok_or_else(|| {
                                    format!("ssa lower: unknown variant {typestate}.{variant}")
                                })?;
                            let c_lit = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::ConstInt(vidx as i128),
                                arm.span,
                            );
                            let cmp = self.emit_ty(
                                TypeExpr::Bool,
                                SsaOp::BinOp {
                                    op: BinOp::Eq,
                                    lhs: discr,
                                    rhs: c_lit,
                                },
                                arm.span,
                            );
                            self.set_term(
                                self.cur_bb,
                                Terminator::Branch {
                                    cond: cmp,
                                    then_bb: body_bb,
                                    else_bb: next_bb,
                                },
                            );
                            self.cur_bb = body_bb;
                            if let Some(bname) = bind {
                                let bty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                                let bslot = self.emit_alloca(&bty, arm.span);
                                self.emit_store(bslot, sv, arm.span);
                                arm_env.insert(
                                    bname.clone(),
                                    VarSlot {
                                        ptr: bslot,
                                        ty: bty,
                                    },
                                );
                            }
                        }
                    }
                    if let Some(ref g) = arm.guard {
                        let gv = self.lower_expr(g, &mut arm_env)?;
                        let gv = self.coerce(gv, &TypeExpr::Bool, arm.span);
                        let guarded_bb = self.new_block("match_guard_ok");
                        self.set_term(
                            self.cur_bb,
                            Terminator::Branch {
                                cond: gv,
                                then_bb: guarded_bb,
                                else_bb: next_bb,
                            },
                        );
                        self.cur_bb = guarded_bb;
                    }
                    let arm_diverges = expr_always_terminates(&arm.body);
                    let aval = self.lower_expr(&arm.body, &mut arm_env)?;
                    if !arm_diverges && !self.is_terminated(self.cur_bb) {
                        res_ty = Some(join_branch_ty(res_ty, self.val_ty(aval)));
                        arm_results.push((self.cur_bb, aval));
                    }
                    self.cur_bb = next_bb;
                }
                self.set_term(self.cur_bb, Terminator::Jump(end_bb));

                let final_ty = res_ty.unwrap_or(TypeExpr::U64);
                let saved_term = self.blocks[alloc_bb].term;
                self.cur_bb = alloc_bb;
                let res_slot = self.emit_alloca(&final_ty, *span);
                let zero = self.default_val(&final_ty, *span);
                self.emit_store(res_slot, zero, *span);
                self.blocks[alloc_bb].term = saved_term;

                for (arm_bb, aval) in arm_results {
                    if !self.is_terminated(arm_bb) {
                        self.cur_bb = arm_bb;
                        let ac = self.coerce(aval, &final_ty, *span);
                        self.emit_store(res_slot, ac, *span);
                        self.set_term(self.cur_bb, Terminator::Jump(end_bb));
                    }
                }
                self.strictly_lt_max = before_lt;
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.invalidate_mutated_in_expr(g);
                    }
                    self.invalidate_mutated_in_expr(&arm.body);
                }
                self.cur_bb = end_bb;
                Ok(self.emit_load(res_slot, &final_ty, *span))
            }
            Expr::FormatStr { parts, span } => {
                let mut acc: Option<ValueId> = None;
                for p in parts {
                    let chunk = match p {
                        FormatPart::Lit(s) => {
                            self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(s.clone()), *span)
                        }
                        FormatPart::Expr(pe) => {
                            let v = self.lower_expr(pe, env)?;
                            let vty = self.val_ty(v);
                            match vty {
                                TypeExpr::Str => v,
                                TypeExpr::F64 => {
                                    self.emit_rt("axiom_f64_to_str", &[v], TypeExpr::Str, *span)
                                }
                                TypeExpr::Bool => {
                                    let ext = self.coerce(v, &TypeExpr::U64, *span);
                                    self.emit_rt("axiom_bool_to_str", &[ext], TypeExpr::Str, *span)
                                }
                                TypeExpr::I64 => {
                                    self.emit_rt("axiom_i64_to_str", &[v], TypeExpr::Str, *span)
                                }
                                _ => {
                                    let u = self.coerce(v, &TypeExpr::U64, *span);
                                    self.emit_rt("axiom_u64_to_str", &[u], TypeExpr::Str, *span)
                                }
                            }
                        }
                    };
                    acc = Some(match acc {
                        None => chunk,
                        Some(prev) => {
                            self.emit_rt("axiom_str_concat", &[prev, chunk], TypeExpr::Str, *span)
                        }
                    });
                }
                Ok(acc.unwrap_or_else(|| {
                    self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(String::new()), *span)
                }))
            }
            Expr::VecLit { elems, span } => {
                let v = self.emit_rt("axiom_vec_new", &[], TypeExpr::Named("Vec".into()), *span);
                for el in elems {
                    let ev = self.lower_expr(el, env)?;
                    let ev = self.coerce(ev, &TypeExpr::U64, *span);
                    self.emit_rt("axiom_vec_push", &[v, ev], TypeExpr::Unit, *span);
                }
                Ok(v)
            }
            other => Err(format!("ssa lower: unsupported expr {:?}", other)),
        }
    }

    fn emit_rt(&mut self, callee: &str, args: &[ValueId], ret_ty: TypeExpr, span: Span) -> ValueId {
        self.emit_ty(
            ret_ty,
            SsaOp::RuntimeCall {
                callee: callee.to_string(),
                args: args.iter().map(|&v| (ParamMode::Read, v)).collect(),
            },
            span,
        )
    }

    fn emit_rt_bool_i64(&mut self, callee: &str, args: &[ValueId], span: Span) -> ValueId {
        let raw = self.emit_rt(callee, args, TypeExpr::U64, span);
        self.emit_ty(TypeExpr::Bool, SsaOp::IntToBool(raw), span)
    }

    fn emit_rt_bool_i8(&mut self, callee: &str, args: &[ValueId], span: Span) -> ValueId {
        self.emit_rt(callee, args, TypeExpr::Bool, span)
    }

    fn lower_method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        span: Span,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<ValueId, String> {
        // 1. Table operations
        if let Some(&tdef) = self.module.tables.get(receiver) {
            return match method {
                "clear" => Ok(self.emit_ty(
                    TypeExpr::Unit,
                    SsaOp::TableOp(SsaTableOp::Clear {
                        table: receiver.into(),
                    }),
                    span,
                )),
                "len" => Ok(self.emit_ty(
                    TypeExpr::U64,
                    SsaOp::TableOp(SsaTableOp::Len {
                        table: receiver.into(),
                    }),
                    span,
                )),
                "insert" => {
                    let mut cargs = Vec::with_capacity(args.len());
                    for (arg, col) in args.iter().zip(tdef.fields.iter()) {
                        let v = self.lower_expr(&arg.expr, env)?;
                        cargs.push(self.coerce(v, &col.ty, span));
                    }
                    Ok(self.emit_ty(
                        TypeExpr::Key(receiver.into()),
                        SsaOp::TableOp(SsaTableOp::Insert {
                            table: receiver.into(),
                            args: cargs,
                        }),
                        span,
                    ))
                }
                "reserve" => {
                    let cap = self.lower_expr(&args[0].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::Reserve {
                            table: receiver.into(),
                            cap,
                        }),
                        span,
                    ))
                }
                "fill_seq" => {
                    let n = self.lower_expr(&args[0].expr, env)?;
                    let start = self.lower_expr(&args[1].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::FillSeq {
                            table: receiver.into(),
                            n,
                            start,
                        }),
                        span,
                    ))
                }
                "sum" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.sum expects column ident".into());
                    };
                    Ok(self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::TableOp(SsaTableOp::Sum {
                            table: receiver.into(),
                            col: col.clone(),
                        }),
                        span,
                    ))
                }
                "add_all" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.add_all expects column ident".into());
                    };
                    let delta = self.lower_expr(&args[1].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::AddAll {
                            table: receiver.into(),
                            col: col.clone(),
                            delta,
                        }),
                        span,
                    ))
                }
                "map_gpu" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: table.map_gpu expects column ident".into());
                    };
                    let mul = self.lower_expr(&args[1].expr, env)?;
                    let add = self.lower_expr(&args[2].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::MapGpu {
                            table: receiver.into(),
                            col: col.clone(),
                            mul,
                            add,
                        }),
                        span,
                    ))
                }
                "map_reduce_sum_gpu" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err(
                            "ssa lower: table.map_reduce_sum_gpu expects column ident".into()
                        );
                    };
                    let mul = self.lower_expr(&args[1].expr, env)?;
                    let add = self.lower_expr(&args[2].expr, env)?;
                    Ok(self.emit_ty(
                        TypeExpr::U64,
                        SsaOp::TableOp(SsaTableOp::MapReduceSumGpu {
                            table: receiver.into(),
                            col: col.clone(),
                            mul,
                            add,
                        }),
                        span,
                    ))
                }
                "gpu_apply" => {
                    let Some(Expr::Var(col, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply expects column ident".into());
                    };
                    let Some(Expr::Var(gpu_fn, _)) = args.get(1).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply expects @gpu fn name".into());
                    };
                    let extra = match args.get(2) {
                        Some(a) => Some(self.lower_expr(&a.expr, env)?),
                        None => None,
                    };
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::GpuApply {
                            table: receiver.into(),
                            col: col.clone(),
                            gpu_fn: gpu_fn.clone(),
                            extra,
                        }),
                        span,
                    ))
                }
                "gpu_apply2" => {
                    let Some(Expr::Var(col_a, _)) = args.first().map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects first column ident".into());
                    };
                    let Some(Expr::Var(col_b, _)) = args.get(1).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects second column ident".into());
                    };
                    let Some(Expr::Var(gpu_fn, _)) = args.get(2).map(|a| &a.expr) else {
                        return Err("ssa lower: gpu_apply2 expects @gpu fn name".into());
                    };
                    let extra = match args.get(3) {
                        Some(a) => Some(self.lower_expr(&a.expr, env)?),
                        None => None,
                    };
                    Ok(self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::TableOp(SsaTableOp::GpuApply2 {
                            table: receiver.into(),
                            col_a: col_a.clone(),
                            col_b: col_b.clone(),
                            gpu_fn: gpu_fn.clone(),
                            extra,
                        }),
                        span,
                    ))
                }
                _ => Err(format!(
                    "ssa lower: unknown table method {receiver}.{method}"
                )),
            };
        }

        // 2. Special static methods (`Task.spawn`, `Console.print`, `Ctx.*`, `Clock.*`, etc.)
        match (receiver, method) {
            ("Task", "spawn") => {
                let Some(Expr::Var(wname, _)) = args.first().map(|a| &a.expr) else {
                    return Err("ssa lower: Task.spawn expects worker fn name".into());
                };
                let faddr = self.emit_ty(
                    TypeExpr::Named("HttpHandler".into()),
                    SsaOp::FnAddr(wname.clone()),
                    span,
                );
                let ctx = self.lower_expr(&args[1].expr, env)?;
                return Ok(self.emit_rt("axiom_spawn_task", &[faddr, ctx], TypeExpr::Unit, span));
            }
            ("Task", "join_all") => {
                return Ok(self.emit_rt("axiom_spawn_wait_all", &[], TypeExpr::Unit, span));
            }
            ("Console", "print") => {
                let mut pvals = Vec::with_capacity(args.len());
                for a in args {
                    pvals.push(self.lower_expr(&a.expr, env)?);
                }
                self.emit_ty(TypeExpr::Unit, SsaOp::Print { args: pvals }, span);
                return Ok(self.emit_unit(span));
            }
            ("Clock", "now") => {
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalClockNow, span));
            }
            ("Rand", "next_u64") => {
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalRandNext, span));
            }
            ("AuditLog", "record") => {
                for a in args {
                    let _ = self.lower_expr(&a.expr, env)?;
                }
                return Ok(self.emit_ty(TypeExpr::U64, SsaOp::GlobalAuditRecord, span));
            }
            ("Ctx", "set") => {
                let p = self.lower_expr(&args[0].expr, env)?;
                let idx = self.lower_expr(&args[1].expr, env)?;
                let val = self.lower_expr(&args[2].expr, env)?;
                let boxed = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(val), span);
                return Ok(self.emit_rt("axiom_ctx_set", &[p, idx, boxed], TypeExpr::Unit, span));
            }
            ("Ctx", m)
                if matches!(
                    m,
                    "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr"
                ) =>
            {
                let p = self.lower_expr(&args[0].expr, env)?;
                let idx = self.lower_expr(&args[1].expr, env)?;
                let raw = self.emit_rt("axiom_ctx_get", &[p, idx], TypeExpr::U64, span);
                let target_ty = match m {
                    "get_f64" => TypeExpr::F64,
                    "get_i64" => TypeExpr::I64,
                    "get_bool" => TypeExpr::Bool,
                    "get_ptr" => TypeExpr::Named("Ctx".into()),
                    _ => TypeExpr::U64,
                };
                return Ok(self.emit_ty(
                    target_ty.clone(),
                    SsaOp::UnboxI64 {
                        val: raw,
                        to_ty: target_ty,
                    },
                    span,
                ));
            }
            _ => {}
        }

        // 3. Evaluate arguments for remaining static and instance calls
        let mut eval_args = Vec::with_capacity(args.len());
        for a in args {
            eval_args.push(self.lower_expr(&a.expr, env)?);
        }

        // Static runtime methods
        let static_res = match (receiver, method) {
            ("Clock", "elapsed_us") => {
                Some(self.emit_rt("axiom_timer_us", &[], TypeExpr::U64, span))
            }
            ("Str", "len") => Some(self.emit_rt("axiom_str_len", &eval_args, TypeExpr::U64, span)),
            ("Str", "eq") => Some(self.emit_rt_bool_i64("axiom_str_eq", &eval_args, span)),
            ("Str", "contains") => {
                Some(self.emit_rt_bool_i64("axiom_str_contains", &eval_args, span))
            }
            ("Str", "concat") => {
                Some(self.emit_rt("axiom_str_concat", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "to_u64") => {
                Some(self.emit_rt("axiom_str_to_u64", &eval_args, TypeExpr::U64, span))
            }
            ("Str", "slice") => {
                Some(self.emit_rt("axiom_str_slice", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "trim") => {
                Some(self.emit_rt("axiom_str_trim", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "starts_with") => {
                Some(self.emit_rt_bool_i64("axiom_str_starts_with", &eval_args, span))
            }
            ("Str", "ends_with") => {
                Some(self.emit_rt_bool_i64("axiom_str_ends_with", &eval_args, span))
            }
            ("Str", "replace") => {
                Some(self.emit_rt("axiom_str_replace", &eval_args, TypeExpr::Str, span))
            }
            ("Str", "byte_at") => {
                Some(self.emit_rt("axiom_str_byte_at", &eval_args, TypeExpr::U64, span))
            }
            ("Str", "eq_slice") => {
                Some(self.emit_rt_bool_i8("axiom_str_eq_slice", &eval_args, span))
            }
            ("Str", "slice_eq") => {
                Some(self.emit_rt_bool_i8("axiom_str_slice_eq", &eval_args, span))
            }
            ("Time", "now_ms") => Some(self.emit_rt("axiom_time_now_ms", &[], TypeExpr::U64, span)),
            ("Time", "now_ns") => Some(self.emit_rt("axiom_time_now_ns", &[], TypeExpr::U64, span)),
            ("Fs", "read_text") => {
                Some(self.emit_rt("axiom_fs_read_text", &eval_args, TypeExpr::Str, span))
            }
            ("Fs", "write_text") => {
                Some(self.emit_rt_bool_i64("axiom_fs_write_text", &eval_args, span))
            }
            ("Io", "argc") => Some(self.emit_rt("axiom_io_argc", &[], TypeExpr::U64, span)),
            ("Io", "arg") => Some(self.emit_rt("axiom_io_arg", &eval_args, TypeExpr::Str, span)),
            ("Io", "read_file") => {
                Some(self.emit_rt("axiom_io_read_file", &eval_args, TypeExpr::Str, span))
            }
            ("Io", "read_sibling") => {
                Some(self.emit_rt("axiom_io_read_sibling", &eval_args, TypeExpr::Str, span))
            }
            ("Io", "check_z3_buf") => {
                Some(self.emit_rt("axiom_io_check_z3_buf", &[], TypeExpr::U64, span))
            }
            ("Out", "reset") => Some(self.emit_rt("axiom_out_reset", &[], TypeExpr::Unit, span)),
            ("Out", "str") => Some(self.emit_rt("axiom_out_str", &eval_args, TypeExpr::Unit, span)),
            ("Out", "u64") => Some(self.emit_rt("axiom_out_u64", &eval_args, TypeExpr::Unit, span)),
            ("Out", "byte") => {
                Some(self.emit_rt("axiom_out_byte", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "snapshot") => {
                Some(self.emit_rt("axiom_out_snapshot", &[], TypeExpr::Str, span))
            }
            ("Out", "sign_macho") => {
                Some(self.emit_rt("axiom_out_sign_macho", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "append_cert") => {
                Some(self.emit_rt("axiom_out_append_cert", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "slice") => {
                Some(self.emit_rt("axiom_out_slice", &eval_args, TypeExpr::Unit, span))
            }
            ("Out", "len") => Some(self.emit_rt("axiom_out_len", &[], TypeExpr::U64, span)),
            ("Out", "write_file") => {
                Some(self.emit_rt_bool_i8("axiom_out_write_file", &eval_args, span))
            }
            ("Out", "write_exec_file") => {
                Some(self.emit_rt_bool_i8("axiom_out_write_exec_file", &eval_args, span))
            }
            ("Gpu", "matmul_f32") => {
                Some(self.emit_rt("axiom_gpu_matmul_f32", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16_relu") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16_relu", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "matmul_f16_gelu") => {
                Some(self.emit_rt("axiom_gpu_matmul_f16_gelu", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "rmsnorm") => {
                Some(self.emit_rt("axiom_gpu_rmsnorm", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "mlp_f16") => {
                Some(self.emit_rt("axiom_gpu_mlp_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "softmax") => {
                Some(self.emit_rt("axiom_gpu_softmax", &eval_args, TypeExpr::F64, span))
            }
            ("Gpu", "flash_attention_f16") => Some(self.emit_rt(
                "axiom_gpu_flash_attention_f16",
                &eval_args,
                TypeExpr::F64,
                span,
            )),
            ("Gpu", "transformer_block_f16") => Some(self.emit_rt(
                "axiom_gpu_transformer_block_f16",
                &eval_args,
                TypeExpr::F64,
                span,
            )),
            ("Gpu", "gemv_q4_f16") => {
                Some(self.emit_rt("axiom_gpu_gemv_q4_f16", &eval_args, TypeExpr::F64, span))
            }
            ("Net", "http_serve") => {
                Some(self.emit_rt("axiom_net_http_serve_bg", &eval_args, TypeExpr::U64, span))
            }
            ("Net", "http_get") => {
                Some(self.emit_rt("axiom_net_http_get", &eval_args, TypeExpr::Str, span))
            }
            ("Net", "http_post") => {
                Some(self.emit_rt("axiom_net_http_post", &eval_args, TypeExpr::Str, span))
            }
            ("Vec", "new") => {
                Some(self.emit_rt("axiom_vec_new", &[], TypeExpr::Named("Vec".into()), span))
            }
            ("Vec", "new_f64") => Some(self.emit_rt(
                "axiom_vec_new",
                &[],
                TypeExpr::Named("Vec<f64>".into()),
                span,
            )),
            ("Vec", "new_str") => Some(self.emit_rt(
                "axiom_vec_new",
                &[],
                TypeExpr::Named("Vec<str>".into()),
                span,
            )),
            ("Map", "new") => {
                Some(self.emit_rt("axiom_map_new", &[], TypeExpr::Named("Map".into()), span))
            }
            ("Map", "new_str") | ("StrMap", "new") => Some(self.emit_rt(
                "axiom_smap_new",
                &[],
                TypeExpr::Named("Map<str,u64>".into()),
                span,
            )),
            ("Channel", "new") => Some(self.emit_rt(
                "axiom_chan_new",
                &[],
                TypeExpr::Named("Channel".into()),
                span,
            )),
            (r, "new") if r.starts_with("Channel<") && r.ends_with('>') => {
                Some(self.emit_rt("axiom_chan_new", &[], TypeExpr::Named(r.to_string()), span))
            }
            (r, "new") if r.starts_with("Map<") && r.ends_with('>') => {
                let sym = if r.starts_with("Map<str,") {
                    "axiom_smap_new"
                } else {
                    "axiom_map_new"
                };
                Some(self.emit_rt(sym, &[], TypeExpr::Named(r.to_string()), span))
            }
            ("Ctx", "alloc") => Some(self.emit_rt(
                "axiom_ctx_alloc",
                &eval_args,
                TypeExpr::Named("Ctx".into()),
                span,
            )),
            ("Ctx", "free") => {
                Some(self.emit_rt("axiom_ctx_free", &eval_args, TypeExpr::Unit, span))
            }
            ("Tensor", "zeros") => Some(self.emit_rt(
                "axiom_tensor_zeros",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "fill") => Some(self.emit_rt(
                "axiom_tensor_fill",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "arange") => Some(self.emit_rt(
                "axiom_tensor_arange",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Tensor", "load_gguf") => Some(self.emit_rt(
                "axiom_tensor_load_gguf",
                &eval_args,
                TypeExpr::Named("Tensor".into()),
                span,
            )),
            ("Arena", "freed_bytes") => {
                Some(self.emit_rt("axiom_arena_freed_bytes", &[], TypeExpr::U64, span))
            }
            ("Mem", "live_allocs") => {
                Some(self.emit_rt("axiom_mem_live_allocs", &[], TypeExpr::U64, span))
            }
            ("Mem", "freed_allocs") => {
                Some(self.emit_rt("axiom_mem_freed_allocs", &[], TypeExpr::U64, span))
            }
            _ => None,
        };
        if let Some(v) = static_res {
            return Ok(v);
        }

        // 4. Instance handle methods (`Vec`, `Vec<f64>`, `Vec<str>`, `Map`, `Map<K,V>`, `Channel`, `Tensor`)
        let Some(slot) = env.get(receiver).cloned() else {
            return Err(format!("ssa lower: unsupported method {receiver}.{method}"));
        };
        let h = self.emit_load(slot.ptr, &slot.ty, span);
        self.lower_instance_method(h, &slot.ty, receiver, method, &eval_args, span)
    }

    fn lower_instance_method(
        &mut self,
        h: ValueId,
        recv_ty: &TypeExpr,
        receiver: &str,
        method: &str,
        eval_args: &[ValueId],
        span: Span,
    ) -> Result<ValueId, String> {
        if method == "__drop" {
            let sym = match recv_ty {
                TypeExpr::Named(n) if n.starts_with("Channel<") => Some("axiom_chan_drop"),
                TypeExpr::Named(n) if n.starts_with("Map<str,") => Some("axiom_smap_drop"),
                TypeExpr::Named(n) if n.starts_with("Map<") => Some("axiom_map_drop"),
                TypeExpr::Named(n) if n.starts_with("Vec<") => Some("axiom_vec_drop"),
                TypeExpr::Named(n) => match n.as_str() {
                    "Vec" => Some("axiom_vec_drop"),
                    "Map" => Some("axiom_map_drop"),
                    "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some("axiom_smap_drop"),
                    "Channel" => Some("axiom_chan_drop"),
                    "Tensor" => Some("axiom_tensor_drop"),
                    _ => None,
                },
                _ => None,
            };
            if let Some(dsym) = sym {
                return Ok(self.emit_rt(dsym, &[h], TypeExpr::Unit, span));
            }
            return Ok(self.emit_unit(span));
        }

        if let TypeExpr::Named(ref n) = recv_ty {
            match n.as_str() {
                "Vec" => {
                    return match method {
                        "push" => {
                            let val = if self.val_ty(eval_args[0]) == TypeExpr::U64 {
                                eval_args[0]
                            } else {
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span)
                            };
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, val)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            Ok(self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            ))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let val = if self.val_ty(eval_args[1]) == TypeExpr::U64 {
                                eval_args[1]
                            } else {
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span)
                            };
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        "pop" => Ok(self.emit_rt("axiom_vec_pop", &[h], TypeExpr::U64, span)),
                        "sum" => Ok(self.emit_rt("axiom_vec_sum", &[h], TypeExpr::U64, span)),
                        _ => Err(format!("ssa lower: unknown Vec method '{method}'")),
                    };
                }
                "Vec<f64>" => {
                    return match method {
                        "push" => {
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, bits)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let raw = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            );
                            Ok(self.emit_ty(
                                TypeExpr::F64,
                                SsaOp::UnboxI64 {
                                    val: raw,
                                    to_ty: TypeExpr::F64,
                                },
                                span,
                            ))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val: bits,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        "sum" => Ok(self.emit_rt("axiom_vec_sum_f64", &[h], TypeExpr::F64, span)),
                        _ => Err(format!("ssa lower: unknown Vec<f64> method '{method}'")),
                    };
                }
                "Vec<str>" => {
                    return match method {
                        "push" => {
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::MethodCall {
                                    receiver_val: Some(h),
                                    receiver_name: receiver.into(),
                                    method: "push".into(),
                                    args: vec![(ParamMode::Read, bits)],
                                    pure: false,
                                },
                                span,
                            ))
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let raw = self.emit_ty(
                                TypeExpr::U64,
                                SsaOp::VecGet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    unchecked: method == "get_unchecked",
                                },
                                span,
                            );
                            Ok(self.emit_ty(
                                TypeExpr::Str,
                                SsaOp::UnboxI64 {
                                    val: raw,
                                    to_ty: TypeExpr::Str,
                                },
                                span,
                            ))
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.coerce(eval_args[0], &TypeExpr::U64, span);
                            let bits =
                                self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span);
                            Ok(self.emit_ty(
                                TypeExpr::Unit,
                                SsaOp::VecSet {
                                    vec_name: receiver.into(),
                                    vec_val: h,
                                    idx,
                                    val: bits,
                                    unchecked: method == "set_unchecked",
                                },
                                span,
                            ))
                        }
                        "len" => Ok(self.emit_ty(
                            TypeExpr::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.into(),
                                vec_val: h,
                            },
                            span,
                        )),
                        _ => Err(format!("ssa lower: unknown Vec<str> method '{method}'")),
                    };
                }
                "Map" => {
                    return match method {
                        "set" => Ok(self.emit_rt(
                            "axiom_map_set",
                            &[h, eval_args[0], eval_args[1]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "get" => Ok(self.emit_rt(
                            "axiom_map_get",
                            &[h, eval_args[0]],
                            TypeExpr::U64,
                            span,
                        )),
                        "has" => {
                            Ok(self.emit_rt_bool_i8("axiom_map_has", &[h, eval_args[0]], span))
                        }
                        "len" => Ok(self.emit_rt("axiom_map_len", &[h], TypeExpr::U64, span)),
                        "remove" => {
                            Ok(self.emit_rt_bool_i8("axiom_map_remove", &[h, eval_args[0]], span))
                        }
                        _ => Err(format!("ssa lower: unknown Map method '{method}'")),
                    };
                }
                "Tensor" => {
                    return match method {
                        "rows" => Ok(self.emit_rt("axiom_tensor_rows", &[h], TypeExpr::U64, span)),
                        "cols" => Ok(self.emit_rt("axiom_tensor_cols", &[h], TypeExpr::U64, span)),
                        "get" => Ok(self.emit_rt(
                            "axiom_tensor_get",
                            &[h, eval_args[0], eval_args[1]],
                            TypeExpr::F64,
                            span,
                        )),
                        "set" => Ok(self.emit_rt(
                            "axiom_tensor_set",
                            &[h, eval_args[0], eval_args[1], eval_args[2]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "sum" => Ok(self.emit_rt("axiom_tensor_sum", &[h], TypeExpr::F64, span)),
                        "add" => Ok(self.emit_rt(
                            "axiom_tensor_add",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "matmul" => Ok(self.emit_rt(
                            "axiom_tensor_matmul",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "gelu" => Ok(self.emit_rt(
                            "axiom_tensor_gelu",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "softmax" => Ok(self.emit_rt(
                            "axiom_tensor_softmax",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "rmsnorm" => Ok(self.emit_rt(
                            "axiom_tensor_rmsnorm",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "mse_loss" => Ok(self.emit_rt(
                            "axiom_tensor_mse_loss",
                            &[h, eval_args[0]],
                            TypeExpr::F64,
                            span,
                        )),
                        "backward_mse" => Ok(self.emit_rt(
                            "axiom_tensor_backward_mse",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "linear_backward_w" => Ok(self.emit_rt(
                            "axiom_tensor_linear_backward_w",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "sgd_step" => Ok(self.emit_rt(
                            "axiom_tensor_sgd_step",
                            &[h, eval_args[0], eval_args[1]],
                            TypeExpr::Unit,
                            span,
                        )),
                        "save_gguf" => Ok(self.emit_rt_bool_i64(
                            "axiom_tensor_save_gguf",
                            &[h, eval_args[0]],
                            span,
                        )),
                        "quantize_q4" => Ok(self.emit_rt(
                            "axiom_tensor_quantize_q4",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "matmul_q4" => Ok(self.emit_rt(
                            "axiom_tensor_matmul_q4",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "transpose" => Ok(self.emit_rt(
                            "axiom_tensor_transpose",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "silu" => Ok(self.emit_rt(
                            "axiom_tensor_silu",
                            &[h],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "rope" => Ok(self.emit_rt(
                            "axiom_tensor_rope",
                            &[h, eval_args[0]],
                            TypeExpr::Named("Tensor".into()),
                            span,
                        )),
                        "argmax" => {
                            Ok(self.emit_rt("axiom_tensor_argmax", &[h], TypeExpr::U64, span))
                        }
                        _ => Err(format!("ssa lower: unknown Tensor method '{method}'")),
                    };
                }
                _ => {}
            }
            if let Some((kty, vty)) = crate::verify::check::parse_map_kv_tys(n) {
                let is_str_key = kty == TypeExpr::Str;
                return match method {
                    "set" => {
                        let vboxed = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[1]), span);
                        let sym = if is_str_key {
                            "axiom_smap_set"
                        } else {
                            "axiom_map_set"
                        };
                        Ok(self.emit_rt(sym, &[h, eval_args[0], vboxed], TypeExpr::Unit, span))
                    }
                    "get" => {
                        let sym = if is_str_key {
                            "axiom_smap_get"
                        } else {
                            "axiom_map_get"
                        };
                        let raw = self.emit_rt(sym, &[h, eval_args[0]], TypeExpr::U64, span);
                        Ok(self.emit_ty(
                            vty.clone(),
                            SsaOp::UnboxI64 {
                                val: raw,
                                to_ty: vty,
                            },
                            span,
                        ))
                    }
                    "has" => {
                        if is_str_key {
                            Ok(self.emit_rt_bool_i64("axiom_smap_has", &[h, eval_args[0]], span))
                        } else {
                            Ok(self.emit_rt_bool_i8("axiom_map_has", &[h, eval_args[0]], span))
                        }
                    }
                    "remove" => {
                        if is_str_key {
                            Ok(
                                self.emit_rt_bool_i64(
                                    "axiom_smap_remove",
                                    &[h, eval_args[0]],
                                    span,
                                ),
                            )
                        } else {
                            Ok(self.emit_rt_bool_i8("axiom_map_remove", &[h, eval_args[0]], span))
                        }
                    }
                    "len" => {
                        let sym = if is_str_key {
                            "axiom_smap_len"
                        } else {
                            "axiom_map_len"
                        };
                        Ok(self.emit_rt(sym, &[h], TypeExpr::U64, span))
                    }
                    _ => Err(format!("ssa lower: unknown Map method '{method}'")),
                };
            }
            if let Some(elem_ty) = crate::verify::check::parse_channel_elem_ty(n) {
                return match method {
                    "__retain" => Ok(self.emit_rt("axiom_chan_retain", &[h], TypeExpr::Unit, span)),
                    "send" => {
                        let boxed = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(eval_args[0]), span);
                        Ok(self.emit_rt("axiom_chan_send", &[h, boxed], TypeExpr::Unit, span))
                    }
                    "recv" => {
                        let raw = self.emit_rt("axiom_chan_recv", &[h], TypeExpr::U64, span);
                        Ok(self.emit_ty(
                            elem_ty.clone(),
                            SsaOp::UnboxI64 {
                                val: raw,
                                to_ty: elem_ty,
                            },
                            span,
                        ))
                    }
                    "len" => Ok(self.emit_rt("axiom_chan_len", &[h], TypeExpr::U64, span)),
                    _ => Err(format!("ssa lower: unknown Channel method '{method}'")),
                };
            }
        }
        Err(format!("ssa lower: unsupported method {receiver}.{method}"))
    }
}
