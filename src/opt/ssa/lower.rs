//! Complete AST -> Middle-End SSA IR lowering (`src/opt/ssa/lower.rs`).
//!
//! Lowers **100% of post-monomorphization Axiom functions** into typed CFG SSA IR (`SsaFn`)
//! so LLVM, ARM64 JIT, and x86_64 JIT consume ONE unified SSA IR with ZERO AST fallback.

mod expr;
mod methods;
mod promote;
mod stmt;

use self::promote::optimize_full_ssa;
use super::*;
use crate::opt::concurrent::CTX;
use crate::opt::mono::REFUSED_CALL;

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
    /// `(continue_bb, break_bb, arena_depth_at_entry)` stack for `break`/`continue` lowering.
    /// A range loop allocates its step block on the first lowered continue.
    loop_stack: Vec<(Option<BlockId>, BlockId, usize)>,
    current_ret_ty: TypeExpr,
}

pub(super) fn lower_fn_to_full_ssa(
    f: &FnDef,
    module: &SsaLowering,
    proven_fn: bool,
    par_counter: &mut usize,
) -> Result<(SsaFn, Vec<SsaFn>), String> {
    lower_full(f, module, proven_fn, par_counter, false)
}

impl SsaLowering<'_> {
    pub(crate) fn lower_full_native(
        &self,
        f: &FnDef,
        proven_fn: bool,
        par_counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower_full(f, self, proven_fn, par_counter, true)
    }
}

fn lower_full(
    f: &FnDef,
    module: &SsaLowering,
    proven_fn: bool,
    par_counter: &mut usize,
    native: bool,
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

    let accelerated = match (native, f.origin_module.as_deref()) {
        (true, Some("<stdlib>/std_bytes")) => ctx.lower_bytes_body(f, &ssa_params),
        _ => None,
    };
    let (terminated, tail_val) = match accelerated {
        Some(result) => (false, Some(result)),
        None => ctx.lower_block(&f.body, &mut env)?,
    };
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
    if proven_fn {
        ssa.apply_smt_proof_facts();
    }
    optimize_full_ssa(&mut ssa, &module.structs, !f.memo);
    for w in &mut extra {
        w.rebuild_cfg_edges();
        w.compute_dominators();
        optimize_full_ssa(w, &module.structs, false);
    }
    Ok((ssa, extra))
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
            loop_stack: Vec::new(),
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
        // A packet of `message_word`. It has one receiver, which frees it.
        if from == TypeExpr::Named(CTX.into()) && self.packet_words(&to).is_some() {
            let value = self.emit_load(val, &to, span);
            self.emit_rt("axiom_ctx_free", &[val], TypeExpr::Unit, span);
            return value;
        }
        self.emit_ty(to.clone(), SsaOp::Coerce { val, to_ty: to }, span)
    }

    // Replace only the native definition. Callers still pass and drop a by-value
    // Bytes aggregate, while the C routines operate on the packed vector handle.
    fn lower_bytes_body(
        &mut self,
        f: &FnDef,
        params: &[(String, SsaType, ValueId)],
    ) -> Option<ValueId> {
        let span = f.body.span;
        match (f.name.as_str(), params) {
            ("__bytes_utf8_prefix", [(_, _, data), (_, SsaType::Bool, reject)]) => {
                let reject = self.coerce(*reject, &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_u8_utf8_prefix",
                    &[*data, reject],
                    TypeExpr::U64,
                    span,
                ))
            }
            ("Bytes__crc32" | "Bytes__sha256", [(_, SsaType::Agg(_), receiver)]) => {
                let vec_ty = TypeExpr::Named("Vec<u8>".into());
                let data = self.emit_ty(
                    vec_ty.clone(),
                    SsaOp::FieldGet {
                        base: *receiver,
                        struct_name: "Bytes".into(),
                        field_idx: 0,
                    },
                    span,
                );
                if f.name == "Bytes__crc32" {
                    return Some(self.emit_rt("axiom_vec_u8_crc32", &[data], TypeExpr::U64, span));
                }
                let digest = self.emit_rt("axiom_vec_u8_sha256", &[data], vec_ty, span);
                Some(self.emit_ty(
                    f.ret_ty.clone(),
                    SsaOp::StructInit {
                        name: "Bytes".into(),
                        fields: vec![digest],
                    },
                    span,
                ))
            }
            _ => None,
        }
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
}
