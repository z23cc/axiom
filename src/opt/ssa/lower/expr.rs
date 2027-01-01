//! Full-SSA expression lowering (operators, calls, aggregates, enums, match, if-expr).

use super::*;

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    /// Evaluates the fields of a literal as they are written and returns them as they are declared.
    fn lower_literal_fields(
        &mut self,
        what: &str,
        declared: &[FieldDef],
        written: &[(String, Expr)],
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<Vec<ValueId>, String> {
        let mut vals = vec![None; declared.len()];
        for (name, value) in written {
            let nth = declared
                .iter()
                .position(|field| &field.name == name)
                .filter(|&nth| vals[nth].is_none())
                .ok_or_else(|| format!("ssa lower: unknown or second field {what}.{name}"))?;
            let val = self.lower_expr_as(value, env, Some(&declared[nth].ty))?;
            vals[nth] = Some(self.coerce(val, &declared[nth].ty, span));
        }
        let all = vals.into_iter().zip(declared).map(|(val, field)| {
            val.ok_or_else(|| format!("ssa lower: missing field {what}.{}", field.name))
        });
        all.collect()
    }

    pub(super) fn lower_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<ValueId, String> {
        self.lower_expr_as(expr, env, None)
    }

    // A branch producing different union members must tag each value before the join.
    pub(super) fn lower_expr_as(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, VarSlot>,
        expected: Option<&TypeExpr>,
    ) -> Result<ValueId, String> {
        let union = expected.filter(|ty| is_tagged(ty));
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
                } else if self.module.fns.contains_key(name.as_str()) && !self.is_total(name) {
                    Ok(self.emit_ty(
                        TypeExpr::Named("HttpHandler".into()),
                        SsaOp::FnAddr(name.clone()),
                        *span,
                    ))
                } else {
                    Err(self.unknown_var(name, *span))
                }
            }
            Expr::Unary {
                op,
                expr: inner,
                span,
            } => {
                let v = self.lower_expr(inner, env)?;
                let vty = self.val_ty(v);
                if vty != TypeExpr::F64 && op.can_fault(inner) {
                    return Ok(self.negate(v, *span));
                }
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
                // `lower_struct_eq` compares these field by field. One word of them says nothing.
                if [&lty, &rty].into_iter().any(|ty| match ty {
                    TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => {
                        self.module.is_aggregate(name)
                    }
                    TypeExpr::Union(_) => true,
                    _ => false,
                }) {
                    return Err(format!(
                        "ssa lower: '{}' on {} and {}",
                        op.as_str(),
                        written(&lty),
                        written(&rty)
                    ));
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
                if *op == BinOp::Mod && out_ty == TypeExpr::F64 {
                    return Ok(self.emit_rt("axiom_f64_rem", &[l, r], out_ty, *span));
                }
                if out_ty != TypeExpr::F64 {
                    let signed = (lty == TypeExpr::I64, rty == TypeExpr::I64);
                    self.check_operands(*op, (l, r), signed, *span);
                }
                Ok(self.emit_ty(
                    out_ty,
                    SsaOp::BinOp {
                        op: *op,
                        lhs: l,
                        rhs: r,
                    },
                    *span,
                ))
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
                let sdef = *self
                    .module
                    .structs
                    .get(name.as_str())
                    .ok_or_else(|| format!("ssa lower: unknown struct '{name}'"))?;
                let fvals = self.lower_literal_fields(name, &sdef.fields, fields, env, *span)?;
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
                let ts = *self
                    .module
                    .typestates
                    .get(typestate.as_str())
                    .ok_or_else(|| format!("ssa lower: unknown typestate '{typestate}'"))?;
                let vidx = ts
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("ssa lower: missing variant {typestate}.{variant}"))?;
                let what = format!("{typestate}.{variant}");
                let declared = &ts.variants[vidx].fields;
                let fvals = self.lower_literal_fields(&what, declared, fields, env, *span)?;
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
                    let cond = self.lower_expr(&args[0].expr, env)?;
                    let cond = self.coerce(cond, &TypeExpr::Bool, *span);
                    let fault = Fault::Assertion;
                    self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond, fault }, *span);
                    return Ok(self.emit_unit(*span));
                }
                if let Some(&ef) = self.module.extern_fns.get(callee.as_str()) {
                    return self.lower_extern_call(ef, args, env, *span);
                }
                let unknown = || match callee.strip_prefix(REFUSED_CALL) {
                    Some(reason) => format!("ssa lower: {reason}"),
                    None => format!("ssa lower: unknown fn '{callee}'"),
                };
                let target = *self.module.fns.get(callee.as_str()).ok_or_else(unknown)?;
                let mut cargs = Vec::with_capacity(args.len());
                for (arg, param) in args.iter().zip(target.params.iter()) {
                    if param.mode == ParamMode::Mut {
                        let (mptr, _) = self.lower_mut_arg_ptr(&arg.expr, env, *span)?;
                        cargs.push((ParamMode::Mut, mptr));
                    } else {
                        let v = self.lower_expr_as(&arg.expr, env, Some(&param.ty))?;
                        let cv = self.coerce(v, &param.ty, *span);
                        cargs.push((param.mode, cv));
                    }
                }
                if let Some(f) = self.opens(callee) {
                    return self.open_call(f, &cargs, *span);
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
            | Expr::Comptime { expr: inner, .. } => self.lower_expr(inner, env),
            Expr::Try { expr: inner, span } => {
                // Only transparent propagation can remain here. An Option/Result return
                // must have gone through the ownership pass with its cleanup edges.
                let val = self.lower_expr(inner, env)?;
                if let TypeExpr::Named(name) | TypeExpr::Typestate(name, _) = self.val_ty(val)
                    && let Some(def) = self.module.typestates.get(name.as_str())
                    && crate::verify::expr_ty::classify_try_variants(
                        &name,
                        &def.variants,
                        &BTreeMap::new(),
                    )
                    .is_some()
                {
                    return Err(format!(
                        "ssa lower: line {}: missing cleanup edge for `?` on {name}",
                        span.line
                    ));
                }
                Ok(val)
            }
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
                    let (_, tv) = self.lower_block_as(then_blk, &mut t_env, union)?;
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

                self.cur_bb = then_bb;
                let mut t_env = env.clone();
                let (t_term, tv) = self.lower_block_as(then_blk, &mut t_env, union)?;
                let then_end_bb = self.cur_bb;

                self.cur_bb = else_bb;
                let mut e_env = env.clone();
                let (e_term, ev) = self.lower_block_as(else_blk, &mut e_env, union)?;
                let else_end_bb = self.cur_bb;

                let then_div = t_term || block_always_terminates(then_blk);
                let else_div = e_term || block_always_terminates(else_blk);
                let mut res_ty: Option<TypeExpr> = None;
                if !then_div && let Some(v) = tv {
                    res_ty = Some(join_branch_ty(res_ty, self.val_ty(v)));
                }
                if !else_div && let Some(v) = ev {
                    res_ty = Some(join_branch_ty(res_ty, self.val_ty(v)));
                }
                let res_ty = union.cloned().or(res_ty).unwrap_or(TypeExpr::U64);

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
                let alloc_bb = self.cur_bb;
                let end_bb = self.new_block("match_end");
                let mut arm_results: Vec<(BlockId, ValueId)> = Vec::new();
                let mut res_ty: Option<TypeExpr> = None;

                for arm in arms {
                    let body_bb = self.new_block("match_arm");
                    let next_bb = self.new_block("match_next");
                    let parent = self.enter_debug_scope(arm.span);
                    let mut arm_env = env.clone();
                    self.lower_pattern(&arm.pattern, sv, next_bb, &mut arm_env, arm.span)?;
                    // Alternatives can use temporary slots. Only the final bindings reach the guard and body.
                    if let Some(debug) = &mut self.debug {
                        for (name, slot) in &arm_env {
                            if env.get(name).is_none_or(|old| old.ptr != slot.ptr) {
                                debug.slots.insert(slot.ptr, (name.clone(), None));
                            }
                        }
                    }
                    self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                    self.cur_bb = body_bb;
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
                    let aval = self.lower_expr_as(&arm.body, &mut arm_env, union)?;
                    if !arm_diverges && !self.is_terminated(self.cur_bb) {
                        res_ty = Some(join_branch_ty(res_ty, self.val_ty(aval)));
                        arm_results.push((self.cur_bb, aval));
                    }
                    self.leave_debug_scope(parent);
                    self.cur_bb = next_bb;
                }
                self.set_term(self.cur_bb, Terminator::Jump(end_bb));

                let final_ty = union.cloned().or(res_ty).unwrap_or(TypeExpr::U64);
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
                self.cur_bb = end_bb;
                Ok(self.emit_load(res_slot, &final_ty, *span))
            }
            Expr::FormatStr { parts, span } => self.lower_format_str(parts, env, *span),
            Expr::VecLit { elems, span, .. } => {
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
}
