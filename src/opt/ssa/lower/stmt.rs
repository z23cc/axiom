//! Full-SSA statement lowering & outlined `par_for` / `parallel` / `spawn` worker builders.

use super::*;

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    pub(super) fn lower_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<(bool, Option<ValueId>), String> {
        self.lower_block_as(blk, env, None)
    }

    pub(super) fn lower_block_as(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, VarSlot>,
        expected: Option<&TypeExpr>,
    ) -> Result<(bool, Option<ValueId>), String> {
        let parent = self.enter_debug_scope(blk.span);
        let result = self.lower_block_contents(blk, env, expected);
        self.leave_debug_scope(parent);
        result
    }

    pub(super) fn lower_block_contents(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, VarSlot>,
        expected: Option<&TypeExpr>,
    ) -> Result<(bool, Option<ValueId>), String> {
        for stmt in &blk.stmts {
            if self.lower_stmt(stmt, env)? {
                if let (
                    Some(debug),
                    Stmt::Return { span, .. } | Stmt::Break(span) | Stmt::Continue(span),
                ) = (&mut self.debug, stmt)
                {
                    debug.exits.insert(self.cur_bb, (debug.scope, *span));
                }
                return Ok((true, None));
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.lower_expr_as(tail, env, expected)?;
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
                let mut v = self.lower_expr_as(value, env, ty.as_ref())?;
                let final_ty = if let Some(ann) = ty {
                    let u = unwrap_ty(ann);
                    v = self.coerce(v, &u, *span);
                    u
                } else {
                    self.val_ty(v)
                };
                let slot = self.emit_alloca(&final_ty, *span);
                if let Some(debug) = &mut self.debug {
                    debug.slots.insert(slot, (name.clone(), None));
                }
                self.emit_store(slot, v, *span);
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
                target: LValue::Var(name, _),
                op: AssignOp::Assign,
                value,
                span,
            } if !env.contains_key(name) => {
                self.lower_term(name, value, env, *span)?;
                Ok(false)
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let expected = match target {
                    LValue::Var(name, _) => env
                        .get(name)
                        .map(|slot| &slot.ty)
                        .filter(|ty| is_tagged(ty))
                        .cloned(),
                    _ => None,
                };
                let rhs = self.lower_expr_as(value, env, expected.as_ref())?;
                match target {
                    LValue::Var(vname, _) => {
                        let slot = env
                            .get(vname)
                            .cloned()
                            .ok_or_else(|| self.unknown_var(vname, *span))?;
                        self.check_writable(vname, slot.ptr)?;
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
                            self.emit_ty(
                                slot.ty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            )
                        };
                        self.emit_store(slot.ptr, new_val, *span);
                    }
                    LValue::Field { base, field, .. } => {
                        let slot = env
                            .get(base)
                            .cloned()
                            .ok_or_else(|| format!("ssa lower: unknown struct var '{base}'"))?;
                        self.check_writable(base, slot.ptr)?;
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
                            self.emit_ty(
                                fty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            )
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
                            self.emit_ty(
                                fty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs: rhs_c,
                                },
                                *span,
                            )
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
            Stmt::Return { value, span } if !self.opened.is_empty() => {
                let rty = self.current_ret_ty.clone();
                let value = match value {
                    Some(value) => Some(self.lower_expr_as(value, env, Some(&rty))?),
                    None => None,
                };
                self.return_from_opened(value, *span);
                Ok(true)
            }
            Stmt::Return { value, span } => {
                if let Some((next_turn, arenas)) = self.turn {
                    if let Some(value) = value {
                        self.lower_expr(value, env)?;
                    }
                    self.exit_arenas(arenas, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(next_turn));
                    return Ok(true);
                }
                self.leaves = true;
                let rv = if let Some(vexpr) = value {
                    let rty = self.current_ret_ty.clone();
                    let v = self.lower_expr_as(vexpr, env, Some(&rty))?;
                    Some(self.coerce(v, &rty, *span))
                } else if self.current_ret_ty == TypeExpr::Unit {
                    None
                } else {
                    let rty = self.current_ret_ty.clone();
                    Some(self.default_val(&rty, *span))
                };
                self.exit_arenas(0, *span);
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

                self.cur_bb = else_bb;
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
                self.cur_bb = end_bb;
                Ok(t_term && e_term)
            }
            Stmt::While { cond, body, .. } => {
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
                self.loop_stack
                    .push((Some(cond_bb), end_bb, self.arena_depth));
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                self.loop_stack.pop();
                if !b_term && !self.is_terminated(self.cur_bb) {
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }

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
                let parent = self.enter_debug_scope(*span);
                let iv_slot = self.emit_alloca(&idx_ty, *span);
                if let Some(debug) = &mut self.debug {
                    debug.slots.insert(iv_slot, (var.clone(), None));
                }
                self.emit_store(iv_slot, sv, *span);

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
                self.loop_stack.push((None, end_bb, self.arena_depth));
                let (b_term, _) = self.lower_block(body, &mut b_env)?;
                let (step_bb, _, _) = self.loop_stack.pop().unwrap();
                let falls_through = !b_term && !self.is_terminated(self.cur_bb);
                if let Some(step) = step_bb {
                    if falls_through {
                        self.set_term(self.cur_bb, Terminator::Jump(step));
                    }
                    self.cur_bb = step;
                }
                if falls_through || step_bb.is_some() {
                    let cur2 = self.emit_load(iv_slot, &idx_ty, *span);
                    let one = self.emit_ty(idx_ty.clone(), SsaOp::ConstInt(1), *span);
                    let next = self.emit_ty(
                        idx_ty.clone(),
                        SsaOp::BinOp {
                            op: BinOp::WrapAdd,
                            lhs: cur2,
                            rhs: one,
                        },
                        *span,
                    );
                    self.emit_store(iv_slot, next, *span);
                    self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
                }

                self.leave_debug_scope(parent);
                self.cur_bb = end_bb;
                Ok(false)
            }
            Stmt::ParFor { .. } => self.lower_par_for(stmt, env).map(|()| false),
            Stmt::Parallel { body, span } => self.lower_parallel(body, *span, env),
            Stmt::Spawn { .. } => {
                Err("ssa lower: the type of a variable that a `spawn` uses is not known".into())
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
                let mut aenv = env.clone();
                let (term, _) = self.lower_block(body, &mut aenv)?;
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
            Stmt::Break(_) | Stmt::Continue(_)
                if self.worker == Some(SsaWorkerKind::ParTask) && self.loop_stack.is_empty() =>
            {
                self.leaves = true;
                self.set_term(self.cur_bb, Terminator::Return(None));
                Ok(true)
            }
            Stmt::Break(span) => {
                let Some(&(_, break_bb, loop_arena)) = self.loop_stack.last() else {
                    return Err("ssa lower: `break` outside of loop".into());
                };
                self.exit_arenas(loop_arena, *span);
                self.set_term(self.cur_bb, Terminator::Jump(break_bb));
                Ok(true)
            }
            Stmt::Continue(span) => {
                let Some(&(cont_bb, _, loop_arena)) = self.loop_stack.last() else {
                    return Err("ssa lower: `continue` outside of loop".into());
                };
                let cont_bb = cont_bb.unwrap_or_else(|| {
                    let step = self.new_block("for_step");
                    self.loop_stack.last_mut().unwrap().0 = Some(step);
                    step
                });
                self.exit_arenas(loop_arena, *span);
                self.set_term(self.cur_bb, Terminator::Jump(cont_bb));
                Ok(true)
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.lower_expr(expr, env)?;
                Ok(false)
            }
        }
    }
}
