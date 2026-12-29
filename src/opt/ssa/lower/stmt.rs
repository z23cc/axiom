//! Full-SSA statement lowering & outlined `par_for` / `parallel` / `spawn` worker builders.

use super::*;

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    pub(super) fn lower_block(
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
                self.loop_stack.push((cond_bb, end_bb, self.arena_depth));
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                self.loop_stack.pop();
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

                let has_continue = block_contains_continue(body);
                let cond_bb = self.new_block("for_cond");
                let body_bb = self.new_block("for_body");
                let step_bb = if has_continue {
                    Some(self.new_block("for_step"))
                } else {
                    None
                };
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
                let cont_target = step_bb.unwrap_or(cond_bb);
                self.loop_stack
                    .push((cont_target, end_bb, self.arena_depth));
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                self.loop_stack.pop();
                self.strictly_lt_max = before_lt;
                if let Some(sbb) = step_bb {
                    if !b_term && !self.is_terminated(self.cur_bb) {
                        self.set_term(self.cur_bb, Terminator::Jump(sbb));
                    }
                    self.cur_bb = sbb;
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
                } else if !b_term && !self.is_terminated(self.cur_bb) {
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
                reduce,
                body,
                span,
            } => {
                let sv = self.lower_expr(start, env)?;
                let ev = self.lower_expr(end, env)?;
                let sv = self.coerce(sv, &TypeExpr::U64, *span);
                let ev = self.coerce(ev, &TypeExpr::U64, *span);

                let red_info = reduce.as_ref().and_then(|(acc_name, red_op)| {
                    env.get(acc_name)
                        .map(|slot| (acc_name.clone(), *red_op, slot.clone()))
                });
                let red_buf = if let Some((_, _, ref slot)) = red_info {
                    let buf = self.emit_alloca(&slot.ty, *span);
                    let zero = if slot.ty == TypeExpr::F64 {
                        self.emit_ty(TypeExpr::F64, SsaOp::ConstFloat(0.0), *span)
                    } else {
                        self.emit_ty(slot.ty.clone(), SsaOp::ConstInt(0), *span)
                    };
                    self.emit_store(buf, zero, *span);
                    Some(buf)
                } else {
                    None
                };

                let mut captured: Vec<(String, TypeExpr, ValueId)> = Vec::new();
                for (name, slot) in env.iter() {
                    if name != var
                        && red_info.as_ref().map(|(rn, _, _)| rn.as_str()) != Some(name.as_str())
                        && self.is_capturable_ty(&slot.ty)
                    {
                        let v = self.emit_load(slot.ptr, &slot.ty, *span);
                        captured.push((name.clone(), slot.ty.clone(), v));
                    }
                }
                let red_cap_idx = if let Some(buf) = red_buf {
                    let idx = captured.len();
                    captured.push(("__ax_red_ptr".into(), TypeExpr::Named("Ctx".into()), buf));
                    Some(idx)
                } else {
                    None
                };
                *self.par_counter += 1;
                let wname = format!("__axiom_parfor_{}", *self.par_counter);
                let red_spec = red_info
                    .as_ref()
                    .zip(red_cap_idx)
                    .map(|((rn, rop, slot), idx)| (rn.as_str(), *rop, &slot.ty, idx));
                let worker = self.build_par_for_worker(
                    &wname,
                    var,
                    &captured
                        .iter()
                        .map(|(n, t, _)| (n.clone(), t.clone()))
                        .collect::<Vec<_>>(),
                    red_spec,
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
                if let (Some((_, red_op, acc_slot)), Some(buf)) = (red_info, red_buf) {
                    let delta = self.emit_load(buf, &acc_slot.ty, *span);
                    let cur_acc = self.emit_load(acc_slot.ptr, &acc_slot.ty, *span);
                    let combined = self.emit_ty(
                        acc_slot.ty.clone(),
                        SsaOp::BinOp {
                            op: red_op,
                            lhs: cur_acc,
                            rhs: delta,
                        },
                        *span,
                    );
                    self.emit_store(acc_slot.ptr, combined, *span);
                }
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
            Stmt::Break(span) => {
                let Some(&(_, break_bb, loop_arena)) = self.loop_stack.last() else {
                    return Err("ssa lower: `break` outside of loop".into());
                };
                for _ in loop_arena..self.arena_depth {
                    self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::RuntimeCall {
                            callee: "axiom_arena_exit".into(),
                            args: Vec::new(),
                        },
                        *span,
                    );
                }
                self.set_term(self.cur_bb, Terminator::Jump(break_bb));
                Ok(true)
            }
            Stmt::Continue(span) => {
                let Some(&(cont_bb, _, loop_arena)) = self.loop_stack.last() else {
                    return Err("ssa lower: `continue` outside of loop".into());
                };
                for _ in loop_arena..self.arena_depth {
                    self.emit_ty(
                        TypeExpr::Unit,
                        SsaOp::RuntimeCall {
                            callee: "axiom_arena_exit".into(),
                            args: Vec::new(),
                        },
                        *span,
                    );
                }
                self.set_term(self.cur_bb, Terminator::Jump(cont_bb));
                Ok(true)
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
        red_spec: Option<(&str, BinOp, &TypeExpr, usize)>,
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
        let mut red_ptr_val: Option<ValueId> = None;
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
            if red_spec.is_some_and(|(_, _, _, ridx)| ridx == idx) {
                red_ptr_val = Some(v);
                continue;
            }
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
        let red_local_slot = if let Some((rname, _, rty, _)) = red_spec {
            let slot = sub.emit_alloca(rty, span);
            let zero = if *rty == TypeExpr::F64 {
                sub.emit_ty(TypeExpr::F64, SsaOp::ConstFloat(0.0), span)
            } else {
                sub.emit_ty(rty.clone(), SsaOp::ConstInt(0), span)
            };
            sub.emit_store(slot, zero, span);
            wenv.insert(
                rname.to_string(),
                VarSlot {
                    ptr: slot,
                    ty: rty.clone(),
                },
            );
            Some(slot)
        } else {
            None
        };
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
        if let (Some((_, rop, rty, _)), Some(rslot), Some(rptr)) =
            (red_spec, red_local_slot, red_ptr_val)
        {
            let local_val = sub.emit_load(rslot, rty, span);
            let rt_fn = match (rop, rty) {
                (BinOp::BitXor, _) => "axiom_atomic_xor_u64",
                (_, TypeExpr::F64) => "axiom_atomic_add_f64",
                _ => "axiom_atomic_add_u64",
            };
            sub.emit_rt(rt_fn, &[rptr, local_val], TypeExpr::Unit, span);
        }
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
        ssa.compute_dominance_frontiers();
        optimize_full_ssa(&mut ssa, &self.module.structs, false);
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
        ssa.compute_dominance_frontiers();
        optimize_full_ssa(&mut ssa, &self.module.structs, false);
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
            loop_stack: Vec::new(),
            current_ret_ty: ret_ty,
        }
    }
}

fn block_contains_continue(blk: &Block) -> bool {
    blk.stmts.iter().any(|st| match st {
        Stmt::Continue(_) => true,
        Stmt::If {
            then_blk, else_blk, ..
        } => {
            block_contains_continue(then_blk)
                || else_blk.as_ref().is_some_and(block_contains_continue)
        }
        Stmt::Arena { body, .. } | Stmt::Parallel { body, .. } => block_contains_continue(body),
        _ => false,
    })
}
