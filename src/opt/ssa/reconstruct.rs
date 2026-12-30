use super::*;

// ============================================================================
// STRUCTURED DE-SSA RECONSTRUCTION (100% SOUND PARALLEL-COPY LOWERING)
// ============================================================================

pub(super) fn reconstruct_ast_from_ssa(ssa: &SsaFn, fn_span: Span) -> Option<Block> {
    // Map every ValueId -> AST variable name (params keep original name; phis & insts get clean SSA names)
    let mut val_names: HashMap<ValueId, String> = HashMap::new();
    let mut const_vals: HashMap<ValueId, Expr> = HashMap::new();
    let mut phi_var_name: HashMap<ValueId, String> = HashMap::new();

    for (pname, _, pid) in &ssa.params {
        val_names.insert(*pid, pname.clone());
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            let name = format!("__ssa_phi_{}", phi.id);
            phi_var_name.insert(phi.id, name.clone());
            val_names.insert(phi.id, name);
        }
        for inst in &bb.insts {
            match &inst.op {
                SsaOp::Param(_, pname) => {
                    val_names.insert(inst.id, pname.clone());
                }
                SsaOp::ConstInt(c) => {
                    const_vals.insert(inst.id, Expr::IntLit(*c, inst.span));
                }
                SsaOp::ConstFloat(f) => {
                    const_vals.insert(inst.id, Expr::FloatLit(f.to_bits(), inst.span));
                }
                SsaOp::ConstBool(b) => {
                    const_vals.insert(inst.id, Expr::BoolLit(*b, inst.span));
                }
                SsaOp::ConstStr(s) => {
                    const_vals.insert(inst.id, Expr::StrLit(s.clone(), inst.span));
                }
                _ => {
                    val_names.insert(inst.id, format!("__ssa_v{}", inst.id));
                }
            }
        }
    }

    // Bind `ForRange` IV phi directly to its original loop var name!
    bind_for_iv_names(&ssa.region, &mut val_names);

    let mut stmts: Vec<Stmt> = Vec::new();
    let mut emitted_blocks: BTreeSet<BlockId> = BTreeSet::new();
    let mut phi_declared: BTreeSet<ValueId> = BTreeSet::new();
    let mut tmp_counter = 0usize;

    // Helper: collect all reachable `PhiNode`s (except ForRange IV phis) so we pre-declare
    // their mutable slots at function entry with safe zero defaults (dominates every block!).
    let mut for_iv_phis = BTreeSet::new();
    collect_for_iv_phis(&ssa.region, &mut for_iv_phis);

    let reachable: BTreeSet<BlockId> = ssa.compute_rpo().into_iter().collect();
    for &bid in &reachable {
        for phi in &ssa.blocks[bid].phis {
            if for_iv_phis.contains(&phi.id) {
                continue;
            }
            if phi_declared.insert(phi.id) {
                let pname = phi_var_name[&phi.id].clone();
                let zero = match phi.ty {
                    SsaType::F64 => Expr::FloatLit(0.0f64.to_bits(), fn_span),
                    SsaType::Bool => Expr::BoolLit(false, fn_span),
                    SsaType::Str => Expr::StrLit(String::new(), fn_span),
                    SsaType::Ptr(_) => {
                        // A pointer phi is rare; bail safely so we never emit an uninitialized ptr!
                        return None;
                    }
                    _ => Expr::IntLit(0, fn_span),
                };
                stmts.push(Stmt::Let {
                    mutable: true,
                    name: pname,
                    ty: Some(phi.ty.to_type_expr()),
                    value: zero,
                    span: fn_span,
                });
            }
        }
    }

    let ctx = ReconstructCtx {
        ssa,
        val_names: &val_names,
        const_vals: &const_vals,
        phi_var_name: &phi_var_name,
        for_iv_phis: &for_iv_phis,
        i64_vals: ssa.i64_values(),
        fn_span,
    };

    let mut ret_val: Option<Expr> = None;
    emit_region(
        &ssa.region,
        &ctx,
        &mut stmts,
        &mut emitted_blocks,
        &mut ret_val,
        &mut tmp_counter,
    )?;

    Some(Block {
        stmts,
        tail: ret_val.map(Box::new),
        span: fn_span,
    })
}

struct ReconstructCtx<'a> {
    ssa: &'a SsaFn,
    val_names: &'a HashMap<ValueId, String>,
    const_vals: &'a HashMap<ValueId, Expr>,
    phi_var_name: &'a HashMap<ValueId, String>,
    for_iv_phis: &'a BTreeSet<ValueId>,
    i64_vals: HashSet<ValueId>,
    fn_span: Span,
}

impl<'a> ReconstructCtx<'a> {
    /// An operand next to `other`. A constant >= 0 loses its `i64` as a plain literal, which
    /// changes the operation unless `other` still makes it signed.
    fn operand(&self, id: ValueId, other: ValueId) -> Option<Expr> {
        let other_is_i64 = self.i64_vals.contains(&other) && !self.const_vals.contains_key(&other);
        match self.const_vals.get(&id) {
            Some(Expr::IntLit(n, span)) if self.i64_vals.contains(&id) && !other_is_i64 => {
                Some(Expr::i64_const(*n as i64, *span))
            }
            _ => self.val_expr(id),
        }
    }

    fn val_expr(&self, id: ValueId) -> Option<Expr> {
        if let Some(c) = self.const_vals.get(&id) {
            return Some(c.clone());
        }
        self.val_names
            .get(&id)
            .map(|n| Expr::Var(n.clone(), self.fn_span))
    }

    fn emit_bb_insts(
        &self,
        bb_id: BlockId,
        skip_ids: &BTreeSet<ValueId>,
        out: &mut Vec<Stmt>,
        emitted_blocks: &mut BTreeSet<BlockId>,
    ) -> Option<()> {
        if !emitted_blocks.insert(bb_id) {
            return Some(());
        }
        let bb = &self.ssa.blocks[bb_id];
        for inst in &bb.insts {
            if skip_ids.contains(&inst.id) {
                continue;
            }
            match &inst.op {
                SsaOp::Param(_, _)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstStr(_) => continue,
                SsaOp::Copy(src) => {
                    let rhs = self.val_expr(*src)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: rhs,
                        span: inst.span,
                    });
                }
                SsaOp::UnaryOp { op, val } => {
                    let v = self.val_expr(*val)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::Unary {
                            op: *op,
                            expr: Box::new(v),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::BinOp { op, lhs, rhs } => {
                    let l = self.operand(*lhs, *rhs)?;
                    let r = self.operand(*rhs, *lhs)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::Binary {
                            op: *op,
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::Call { callee, args, .. } => {
                    let mut cargs = Vec::with_capacity(args.len());
                    for (mode, av) in args {
                        cargs.push(CallArg {
                            mode: *mode,
                            expr: self.val_expr(*av)?,
                            span: inst.span,
                        });
                    }
                    let expr = Expr::Call {
                        callee: callee.clone(),
                        args: cargs,
                        span: inst.span,
                    };
                    if inst.ty == SsaType::Unit {
                        out.push(Stmt::ExprStmt {
                            expr,
                            span: inst.span,
                        });
                    } else {
                        let dst = self.val_names.get(&inst.id)?.clone();
                        out.push(Stmt::Let {
                            mutable: false,
                            name: dst,
                            ty: Some(inst.ty.to_type_expr()),
                            value: expr,
                            span: inst.span,
                        });
                    }
                }
                SsaOp::Assert {
                    cond,
                    fault: Fault::Assertion,
                } => {
                    let expr = Expr::Call {
                        callee: "assert".into(),
                        args: vec![CallArg::read(self.val_expr(*cond)?)],
                        span: inst.span,
                    };
                    out.push(Stmt::ExprStmt {
                        expr,
                        span: inst.span,
                    });
                }
                SsaOp::MethodCall {
                    receiver_val,
                    receiver_name,
                    method,
                    args,
                    ..
                } => {
                    let recv = match receiver_val {
                        Some(rv) => self.val_names.get(rv)?.clone(),
                        None => receiver_name.clone(),
                    };
                    let mut cargs = Vec::with_capacity(args.len());
                    for (mode, av) in args {
                        cargs.push(CallArg {
                            mode: *mode,
                            expr: self.val_expr(*av)?,
                            span: inst.span,
                        });
                    }
                    let expr = Expr::MethodCall {
                        receiver: recv,
                        method: method.clone(),
                        args: cargs,
                        span: inst.span,
                    };
                    if inst.ty == SsaType::Unit {
                        out.push(Stmt::ExprStmt {
                            expr,
                            span: inst.span,
                        });
                    } else {
                        let dst = self.val_names.get(&inst.id)?.clone();
                        out.push(Stmt::Let {
                            mutable: true,
                            name: dst,
                            ty: Some(inst.ty.to_type_expr()),
                            value: expr,
                            span: inst.span,
                        });
                    }
                }
                SsaOp::VecGet {
                    vec_val,
                    idx,
                    unchecked,
                    ..
                } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let ix = self.val_expr(*idx)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::MethodCall {
                            receiver: recv,
                            method: if *unchecked {
                                "get_unchecked".into()
                            } else {
                                "get".into()
                            },
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: ix,
                                span: inst.span,
                            }],
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::VecSet {
                    vec_val,
                    idx,
                    val,
                    unchecked,
                    ..
                } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let ix = self.val_expr(*idx)?;
                    let v = self.val_expr(*val)?;
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: recv,
                            method: if *unchecked {
                                "set_unchecked".into()
                            } else {
                                "set".into()
                            },
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: ix,
                                    span: inst.span,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: v,
                                    span: inst.span,
                                },
                            ],
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::VecLen { vec_val, .. } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(TypeExpr::U64),
                        value: Expr::MethodCall {
                            receiver: recv,
                            method: "len".into(),
                            args: Vec::new(),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::RuntimeCall { .. }
                | SsaOp::LoadVar(_)
                | SsaOp::StoreVar(_, _)
                | SsaOp::Select { .. }
                | SsaOp::Crc32Byte { .. } => return None,
                _ => return None,
            }
        }
        Some(())
    }

    /// Parallel-copy-safe Phi updates along CFG edge `pred_bb -> target_bb`.
    fn emit_phi_copies(
        &self,
        pred_bb: BlockId,
        target_bb: BlockId,
        out: &mut Vec<Stmt>,
        tmp_counter: &mut usize,
    ) -> Option<()> {
        let mut copies: Vec<(String, TypeExpr, Expr)> = Vec::new();
        for phi in &self.ssa.blocks[target_bb].phis {
            if self.for_iv_phis.contains(&phi.id) {
                continue;
            }
            if let Some(&(_, src_v)) = phi.incoming.iter().find(|(p, _)| *p == pred_bb) {
                let dst = self.phi_var_name.get(&phi.id)?.clone();
                let rhs = self.val_expr(src_v)?;
                if !matches!(&rhs, Expr::Var(v, _) if v == &dst) {
                    copies.push((dst, phi.ty.to_type_expr(), rhs));
                }
            }
        }
        if copies.len() <= 1 {
            for (dst, _, rhs) in copies {
                out.push(Stmt::Assign {
                    target: LValue::Var(dst, self.fn_span),
                    op: AssignOp::Assign,
                    value: rhs,
                    span: self.fn_span,
                });
            }
        } else {
            // Parallel copy via staging temps prevents swap clobbering (`a=b; b=a+b`)!
            let mut staged = Vec::with_capacity(copies.len());
            for (dst, ty, rhs) in copies {
                *tmp_counter += 1;
                let t = format!("__ssa_pc_{}", *tmp_counter);
                out.push(Stmt::Let {
                    mutable: false,
                    name: t.clone(),
                    ty: Some(ty),
                    value: rhs,
                    span: self.fn_span,
                });
                staged.push((dst, t));
            }
            for (dst, t) in staged {
                out.push(Stmt::Assign {
                    target: LValue::Var(dst, self.fn_span),
                    op: AssignOp::Assign,
                    value: Expr::Var(t, self.fn_span),
                    span: self.fn_span,
                });
            }
        }
        Some(())
    }
}

fn emit_region(
    r: &Region,
    ctx: &ReconstructCtx<'_>,
    out: &mut Vec<Stmt>,
    emitted_blocks: &mut BTreeSet<BlockId>,
    ret_val: &mut Option<Expr>,
    tmp_counter: &mut usize,
) -> Option<()> {
    let empty_skip = BTreeSet::new();
    match r {
        Region::Block(bid) => {
            ctx.emit_bb_insts(*bid, &empty_skip, out, emitted_blocks)?;
            if let Terminator::Return(Some(v)) = ctx.ssa.blocks[*bid].term {
                *ret_val = Some(ctx.val_expr(v)?);
            }
            Some(())
        }
        Region::Seq(rs) => {
            for sub in rs {
                emit_region(sub, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
            }
            Some(())
        }
        Region::If {
            cond_bb,
            then_entry,
            then_region,
            then_exit,
            else_entry,
            else_region,
            else_exit,
            merge_bb,
        } => {
            ctx.emit_bb_insts(*cond_bb, &empty_skip, out, emitted_blocks)?;
            match ctx.ssa.blocks[*cond_bb].term {
                // SCCP pruned the false branch -> emit ONLY `then`!
                Terminator::Jump(t) if t == *then_entry => {
                    emit_region(then_region, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
                    ctx.emit_phi_copies(*then_exit, *merge_bb, out, tmp_counter)?;
                    Some(())
                }
                // SCCP pruned the true branch -> emit ONLY `else`!
                Terminator::Jump(t) if t == *else_entry => {
                    emit_region(else_region, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
                    ctx.emit_phi_copies(*else_exit, *merge_bb, out, tmp_counter)?;
                    Some(())
                }
                Terminator::Branch { cond, .. } => {
                    let cexpr = ctx.val_expr(cond)?;
                    let mut t_stmts = Vec::new();
                    let mut t_ret = None;
                    emit_region(
                        then_region,
                        ctx,
                        &mut t_stmts,
                        emitted_blocks,
                        &mut t_ret,
                        tmp_counter,
                    )?;
                    ctx.emit_phi_copies(*then_exit, *merge_bb, &mut t_stmts, tmp_counter)?;

                    let mut e_stmts = Vec::new();
                    let mut e_ret = None;
                    emit_region(
                        else_region,
                        ctx,
                        &mut e_stmts,
                        emitted_blocks,
                        &mut e_ret,
                        tmp_counter,
                    )?;
                    ctx.emit_phi_copies(*else_exit, *merge_bb, &mut e_stmts, tmp_counter)?;

                    out.push(Stmt::If {
                        cond: cexpr,
                        then_blk: Block {
                            stmts: t_stmts,
                            tail: None,
                            span: ctx.fn_span,
                        },
                        else_blk: if e_stmts.is_empty() {
                            None
                        } else {
                            Some(Block {
                                stmts: e_stmts,
                                tail: None,
                                span: ctx.fn_span,
                            })
                        },
                        span: ctx.fn_span,
                    });
                    Some(())
                }
                _ => None,
            }
        }
        Region::While {
            preheader_bb,
            header_bb,
            body_region,
            latch_bb,
        } => {
            ctx.emit_bb_insts(*preheader_bb, &empty_skip, out, emitted_blocks)?;
            ctx.emit_phi_copies(*preheader_bb, *header_bb, out, tmp_counter)?;

            // Emit header condition evaluation before loop & at end of loop body
            let Terminator::Branch { cond, .. } = ctx.ssa.blocks[*header_bb].term else {
                return None;
            };
            let mut hdr_pre = Vec::new();
            let mut hdr_seen = BTreeSet::new();
            ctx.emit_bb_insts(*header_bb, &empty_skip, &mut hdr_pre, &mut hdr_seen)?;
            // If header has instructions beyond a simple condition, fall back safely
            if !hdr_pre.is_empty() {
                // Convert `while` with header instructions into `let mut __c = ...; while __c { body; __c = ...; }`
                let cond_var = format!("__ssa_wc_{}", *header_bb);
                out.extend(hdr_pre.clone());
                let cexpr = ctx.val_expr(cond)?;
                out.push(Stmt::Let {
                    mutable: true,
                    name: cond_var.clone(),
                    ty: Some(TypeExpr::Bool),
                    value: cexpr.clone(),
                    span: ctx.fn_span,
                });
                let mut b_stmts = Vec::new();
                let mut b_ret = None;
                emit_region(
                    body_region,
                    ctx,
                    &mut b_stmts,
                    emitted_blocks,
                    &mut b_ret,
                    tmp_counter,
                )?;
                ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;
                b_stmts.extend(hdr_pre);
                b_stmts.push(Stmt::Assign {
                    target: LValue::Var(cond_var.clone(), ctx.fn_span),
                    op: AssignOp::Assign,
                    value: cexpr,
                    span: ctx.fn_span,
                });
                out.push(Stmt::While {
                    cond: Expr::Var(cond_var, ctx.fn_span),
                    invariants: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: b_stmts,
                        tail: None,
                        span: ctx.fn_span,
                    },
                    span: ctx.fn_span,
                });
            } else {
                let cexpr = ctx.val_expr(cond)?;
                let mut b_stmts = Vec::new();
                let mut b_ret = None;
                emit_region(
                    body_region,
                    ctx,
                    &mut b_stmts,
                    emitted_blocks,
                    &mut b_ret,
                    tmp_counter,
                )?;
                ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;
                out.push(Stmt::While {
                    cond: cexpr,
                    invariants: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: b_stmts,
                        tail: None,
                        span: ctx.fn_span,
                    },
                    span: ctx.fn_span,
                });
            }
            Some(())
        }
        Region::ForRange {
            var,
            preheader_bb,
            start_val,
            end_val,
            header_bb,
            iv_phi_id,
            body_region,
            latch_bb,
        } => {
            // Emit ALL LICM-hoisted instructions in `preheader_bb` BEFORE the `for` loop!
            ctx.emit_bb_insts(*preheader_bb, &empty_skip, out, emitted_blocks)?;
            ctx.emit_phi_copies(*preheader_bb, *header_bb, out, tmp_counter)?;

            // Skip synthetic `iv + 1` increment in latch ONLY when no other instruction uses it
            // (GVN may legitimately share `iv + 1` with body expressions like `v.push(i + 1)`!).
            let mut latch_skip = BTreeSet::new();
            if let Some(iv_phi) = ctx.ssa.blocks[*header_bb]
                .phis
                .iter()
                .find(|p| p.id == *iv_phi_id)
            {
                if let Some(&(_, next_iv)) = iv_phi.incoming.iter().find(|(p, _)| *p == *latch_bb) {
                    let used_in_body = ctx.ssa.blocks.iter().any(|bb| {
                        bb.insts.iter().any(|i| i.op.operands().contains(&next_iv))
                            || matches!(bb.term, Terminator::Branch { cond, .. } if cond == next_iv)
                            || matches!(bb.term, Terminator::Return(Some(v)) if v == next_iv)
                    });
                    if !used_in_body {
                        latch_skip.insert(next_iv);
                    }
                }
            }

            let start_e = ctx.val_expr(*start_val)?;
            let end_e = ctx.val_expr(*end_val)?;
            let mut b_stmts = Vec::new();
            let mut b_ret = None;

            // Emit any remaining body instructions (skipping latch IV increment!)
            emit_region_with_skip(
                body_region,
                *latch_bb,
                &latch_skip,
                ctx,
                &mut b_stmts,
                emitted_blocks,
                &mut b_ret,
                tmp_counter,
            )?;
            ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;

            out.push(Stmt::ForRange {
                var: var.clone(),
                start: start_e,
                end: end_e,
                body: Block {
                    stmts: b_stmts,
                    tail: None,
                    span: ctx.fn_span,
                },
                span: ctx.fn_span,
            });
            Some(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_region_with_skip(
    r: &Region,
    skip_bb: BlockId,
    skip_ids: &BTreeSet<ValueId>,
    ctx: &ReconstructCtx<'_>,
    out: &mut Vec<Stmt>,
    emitted_blocks: &mut BTreeSet<BlockId>,
    ret_val: &mut Option<Expr>,
    tmp_counter: &mut usize,
) -> Option<()> {
    match r {
        Region::Block(bid) if *bid == skip_bb => {
            ctx.emit_bb_insts(*bid, skip_ids, out, emitted_blocks)
        }
        Region::Seq(rs) => {
            for sub in rs {
                emit_region_with_skip(
                    sub,
                    skip_bb,
                    skip_ids,
                    ctx,
                    out,
                    emitted_blocks,
                    ret_val,
                    tmp_counter,
                )?;
            }
            Some(())
        }
        _ => emit_region(r, ctx, out, emitted_blocks, ret_val, tmp_counter),
    }
}

fn bind_for_iv_names(r: &Region, val_names: &mut HashMap<ValueId, String>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                bind_for_iv_names(sub, val_names);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            bind_for_iv_names(then_region, val_names);
            bind_for_iv_names(else_region, val_names);
        }
        Region::While { body_region, .. } => bind_for_iv_names(body_region, val_names),
        Region::ForRange {
            var,
            iv_phi_id,
            body_region,
            ..
        } => {
            val_names.insert(*iv_phi_id, var.clone());
            bind_for_iv_names(body_region, val_names);
        }
    }
}

fn collect_for_iv_phis(r: &Region, out: &mut BTreeSet<ValueId>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                collect_for_iv_phis(sub, out);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            collect_for_iv_phis(then_region, out);
            collect_for_iv_phis(else_region, out);
        }
        Region::While { body_region, .. } => collect_for_iv_phis(body_region, out),
        Region::ForRange {
            iv_phi_id,
            body_region,
            ..
        } => {
            out.insert(*iv_phi_id);
            collect_for_iv_phis(body_region, out);
        }
    }
}
