//! Full-SSA expression lowering (operators, calls, aggregates, enums, match, if-expr).

use super::*;

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    fn lower_single_pattern_test(
        &mut self,
        pat: &Pattern,
        val: ValueId,
        val_ty: &TypeExpr,
        fail_bb: BlockId,
        span: Span,
        arm_env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<(), String> {
        match pat {
            Pattern::Wildcard => Ok(()),
            Pattern::Bind(bname) => {
                let bslot = self.emit_alloca(val_ty, span);
                self.emit_store(bslot, val, span);
                arm_env.insert(
                    bname.clone(),
                    VarSlot {
                        ptr: bslot,
                        ty: val_ty.clone(),
                    },
                );
                Ok(())
            }
            Pattern::Int(n) => {
                let cmp_ty = if *val_ty == TypeExpr::I64 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                let lhs = if *val_ty == cmp_ty {
                    val
                } else {
                    self.coerce(val, &cmp_ty, span)
                };
                let c_lit = self.emit_ty(cmp_ty, SsaOp::ConstInt(*n), span);
                let cmp = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: BinOp::Eq,
                        lhs,
                        rhs: c_lit,
                    },
                    span,
                );
                let cont_bb = self.new_block("pat_ok");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp,
                        then_bb: cont_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = cont_bb;
                Ok(())
            }
            Pattern::Range {
                start,
                end,
                inclusive,
            } => {
                let cmp_ty = if *val_ty == TypeExpr::I64 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                let lhs = if *val_ty == cmp_ty {
                    val
                } else {
                    self.coerce(val, &cmp_ty, span)
                };
                let c_lo = self.emit_ty(cmp_ty.clone(), SsaOp::ConstInt(*start), span);
                let ge_lo = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: BinOp::Ge,
                        lhs,
                        rhs: c_lo,
                    },
                    span,
                );
                let chk_hi_bb = self.new_block("pat_rng_hi");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: ge_lo,
                        then_bb: chk_hi_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = chk_hi_bb;
                let c_hi = self.emit_ty(cmp_ty, SsaOp::ConstInt(*end), span);
                let hi_op = if *inclusive { BinOp::Le } else { BinOp::Lt };
                let cmp_hi = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: hi_op,
                        lhs,
                        rhs: c_hi,
                    },
                    span,
                );
                let cont_bb = self.new_block("pat_ok");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp_hi,
                        then_bb: cont_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = cont_bb;
                Ok(())
            }
            Pattern::Bool(b) => {
                let b_u64 = self.coerce(val, &TypeExpr::U64, span);
                let c_lit =
                    self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(if *b { 1 } else { 0 }), span);
                let cmp = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: BinOp::Eq,
                        lhs: b_u64,
                        rhs: c_lit,
                    },
                    span,
                );
                let cont_bb = self.new_block("pat_ok");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp,
                        then_bb: cont_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = cont_bb;
                Ok(())
            }
            Pattern::Str(lit) => {
                let c_str = self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(lit.clone()), span);
                let cmp = self.emit_rt_bool_i64("axiom_str_eq", &[val, c_str], span);
                let cont_bb = self.new_block("pat_ok");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp,
                        then_bb: cont_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = cont_bb;
                Ok(())
            }
            Pattern::Tuple(nested) => {
                self.lower_tuple_pattern_tests(nested, val, val_ty, fail_bb, span, arm_env)
            }
            Pattern::Or(alts) => {
                let ok_bb = self.new_block("pat_or_ok");
                for (ai, alt) in alts.iter().enumerate() {
                    let is_last = ai + 1 == alts.len();
                    let next_try = if is_last {
                        fail_bb
                    } else {
                        self.new_block("pat_or_next")
                    };
                    let mut alt_env = arm_env.clone();
                    self.lower_single_pattern_test(alt, val, val_ty, next_try, span, &mut alt_env)?;
                    self.set_term(self.cur_bb, Terminator::Jump(ok_bb));
                    if !is_last {
                        self.cur_bb = next_try;
                    }
                }
                self.cur_bb = ok_bb;
                Ok(())
            }
            Pattern::Variant {
                typestate,
                variant,
                bind,
            } => {
                let ts = *self
                    .module
                    .typestates
                    .get(typestate.as_str())
                    .ok_or_else(|| format!("ssa lower: unknown enum {typestate}"))?;
                let vidx = ts
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("ssa lower: unknown variant {typestate}.{variant}"))?;
                let tag = self.emit_ty(
                    TypeExpr::U64,
                    SsaOp::VariantTag {
                        base: val,
                        typestate: typestate.clone(),
                    },
                    span,
                );
                let c_lit = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(vidx as i128), span);
                let cmp = self.emit_ty(
                    TypeExpr::Bool,
                    SsaOp::BinOp {
                        op: BinOp::Eq,
                        lhs: tag,
                        rhs: c_lit,
                    },
                    span,
                );
                let cont_bb = self.new_block("pat_ok");
                self.set_term(
                    self.cur_bb,
                    Terminator::Branch {
                        cond: cmp,
                        then_bb: cont_bb,
                        else_bb: fail_bb,
                    },
                );
                self.cur_bb = cont_bb;
                if let Some(bname) = bind {
                    let bty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                    let bslot = self.emit_alloca(&bty, span);
                    self.emit_store(bslot, val, span);
                    arm_env.insert(
                        bname.clone(),
                        VarSlot {
                            ptr: bslot,
                            ty: bty,
                        },
                    );
                }
                Ok(())
            }
        }
    }

    fn lower_tuple_pattern_tests(
        &mut self,
        pats: &[Pattern],
        val: ValueId,
        val_ty: &TypeExpr,
        fail_bb: BlockId,
        span: Span,
        arm_env: &mut BTreeMap<String, VarSlot>,
    ) -> Result<(), String> {
        let TypeExpr::Named(sname) = val_ty else {
            return Err(format!(
                "ssa lower: tuple pattern on non-struct type {}",
                val_ty.display()
            ));
        };
        let sdef = *self
            .module
            .structs
            .get(sname.as_str())
            .ok_or_else(|| format!("ssa lower: unknown tuple struct {sname}"))?;
        for (i, sub) in pats.iter().enumerate() {
            let fname = format!("_{i}");
            let (fidx, fd) = sdef
                .fields
                .iter()
                .enumerate()
                .find(|(_, f)| f.name == fname)
                .ok_or_else(|| format!("ssa lower: missing field {fname} on {sname}"))?;
            let fty = unwrap_ty(&fd.ty);
            let fval = self.emit_ty(
                fty.clone(),
                SsaOp::FieldGet {
                    base: val,
                    struct_name: sname.clone(),
                    field_idx: fidx,
                },
                span,
            );
            self.lower_single_pattern_test(sub, fval, &fty, fail_bb, span, arm_env)?;
        }
        Ok(())
    }

    pub(super) fn lower_expr(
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
                        lty.display(),
                        rty.display()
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
                        Pattern::Str(lit) => {
                            let c_str =
                                self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(lit.clone()), arm.span);
                            let cmp = self.emit_rt_bool_i64("axiom_str_eq", &[sv, c_str], arm.span);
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
                        Pattern::Range { .. } | Pattern::Or(_) => {
                            self.lower_single_pattern_test(
                                &arm.pattern,
                                sv,
                                &sv_ty,
                                next_bb,
                                arm.span,
                                &mut arm_env,
                            )?;
                            self.set_term(self.cur_bb, Terminator::Jump(body_bb));
                            self.cur_bb = body_bb;
                        }
                        Pattern::Tuple(pats) => {
                            self.lower_tuple_pattern_tests(
                                pats,
                                sv,
                                &sv_ty,
                                next_bb,
                                arm.span,
                                &mut arm_env,
                            )?;
                            self.set_term(self.cur_bb, Terminator::Jump(body_bb));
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
