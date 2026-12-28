use super::*;

impl LlvmCodegen {
    pub(super) fn emit_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, LocalSlot>,
        ir: &mut String,
    ) -> Result<LlvmVal, String> {
        match expr {
            Expr::IntLit(v, _) => Ok(LlvmVal {
                reg: v.to_string(),
                ty: if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                },
            }),
            Expr::FloatLit(bits, _) => Ok(LlvmVal {
                reg: format!("0x{:016X}", bits),
                ty: TypeExpr::F64,
            }),
            Expr::BoolLit(b, _) => Ok(LlvmVal {
                reg: if *b { "true" } else { "false" }.into(),
                ty: TypeExpr::Bool,
            }),
            Expr::StrLit(s, _) => {
                let sym = self.intern_str(s);
                Ok(LlvmVal {
                    reg: sym,
                    ty: TypeExpr::Str,
                })
            }
            Expr::UnitLit(_) => Ok(LlvmVal {
                reg: "0".into(),
                ty: TypeExpr::Unit,
            }),
            Expr::Var(name, _) => {
                let slot = env
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("codegen: unknown var '{}'", name))?;
                let lty = self.llvm_ty(&slot.ty);
                let out = self.tmp();
                ir.push_str(&format!("  {} = load {}, ptr {}\n", out, lty, slot.ptr_reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: slot.ty,
                })
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.emit_expr(inner, env, ir)?;
                let out = self.tmp();
                match op {
                    UnaryOp::Not => {
                        ir.push_str(&format!("  {} = xor i1 {}, true\n", out, v.reg));
                        Ok(LlvmVal {
                            reg: out,
                            ty: TypeExpr::Bool,
                        })
                    }
                    UnaryOp::Neg => {
                        if v.ty == TypeExpr::F64 {
                            ir.push_str(&format!("  {} = fneg double {}\n", out, v.reg));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        } else {
                            ir.push_str(&format!("  {} = sub i64 0, {}\n", out, v.reg));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::I64,
                            })
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::And || *op == BinOp::Or {
                    let l = self.emit_expr(lhs, env, ir)?;
                    let slot = self.tmp();
                    let l_rhs = self.lbl("sc_rhs");
                    let l_end = self.lbl("sc_end");
                    ir.push_str(&format!("  {} = alloca i1\n", slot));
                    ir.push_str(&format!("  store i1 {}, ptr {}\n", l.reg, slot));
                    if *op == BinOp::And {
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            l.reg, l_rhs, l_end, l_rhs
                        ));
                    } else {
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            l.reg, l_end, l_rhs, l_rhs
                        ));
                    }
                    let r = self.emit_expr(rhs, env, ir)?;
                    ir.push_str(&format!(
                        "  store i1 {}, ptr {}\n  br label %{}\n\n{}:\n",
                        r.reg, slot, l_end, l_end
                    ));
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = load i1, ptr {}\n", out, slot));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    });
                }
                let l = self.emit_expr(lhs, env, ir)?;
                let r = self.emit_expr(rhs, env, ir)?;
                let proven=self.binop_provably_no_overflow(*op,lhs,rhs);
                self.emit_binary_values(op,l,r,proven,ir)
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                // Direct SoA columnar load for `Table[key].field`!
                if let Expr::TableIndex { table, key, .. } = inner.as_ref() {
                    let kv = self.emit_expr(key, env, ir)?;
                    let fty = self.tables[table]
                        .fields
                        .iter()
                        .find(|f| &f.name == field)
                        .map(|f| f.ty.clone())
                        .unwrap_or(TypeExpr::U64);
                    let lty = self.llvm_ty(&fty);
                    let load_ty = if lty == "ptr" { "ptr" } else { "i64" };
                    let arr = self.tmp();
                    let gep = self.tmp();
                    let raw = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n",
                        arr, table, field
                    ));
                    ir.push_str(&format!(
                        "  {} = getelementptr inbounds {}, ptr {}, i64 {}\n",
                        gep, load_ty, arr, kv.reg
                    ));
                    ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, load_ty, gep));
                    if lty == "i1" {
                        let b = self.tmp();
                        ir.push_str(&format!("  {} = trunc i64 {} to i1\n", b, raw));
                        return Ok(LlvmVal { reg: b, ty: fty });
                    }
                    return Ok(LlvmVal { reg: raw, ty: fty });
                }

                let base = self.emit_expr(inner, env, ir)?;
                match &base.ty {
                    TypeExpr::Named(sname) => {
                        let sdef = self.structs[sname].clone();
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("missing field {}.{}", sname, field))?;
                        let fty = sdef.fields[fidx].ty.clone();
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {} = extractvalue %struct.{} {}, {}\n",
                            out, sname, base.reg, fidx
                        ));
                        Ok(LlvmVal { reg: out, ty: fty })
                    }
                    TypeExpr::Typestate(ts_name, var_name) => {
                        let ts = self.typestates[ts_name].clone();
                        let vdef = ts
                            .variants
                            .iter()
                            .find(|v| &v.name == var_name)
                            .ok_or_else(|| format!("missing variant {}<{}>", ts_name, var_name))?;
                        let fidx = vdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| {
                                format!("missing field {}<{}>.{}", ts_name, var_name, field)
                            })?;
                        let fty = vdef.fields[fidx].ty.clone();
                        let raw = self.tmp();
                        ir.push_str(&format!(
                            "  {} = extractvalue %ts.{} {}, 1, {}\n",
                            raw, ts_name, base.reg, fidx
                        ));
                        let out = self.unbox_i64_to_ty(&raw, &fty, ir);
                        Ok(LlvmVal { reg: out, ty: fty })
                    }
                    other => Err(format!("codegen: field access on {:?}", other)),
                }
            }
            Expr::StructLit { name, fields, .. } => {
                let sdef = self.structs[name].clone();
                let mut agg = "undef".to_string();
                for (idx, fdef) in sdef.fields.iter().enumerate() {
                    let fexpr = fields
                        .iter()
                        .find(|(k, _)| k == &fdef.name)
                        .map(|(_, e)| e)
                        .ok_or_else(|| format!("missing field {} in {}", fdef.name, name))?;
                    let fv = self.emit_expr(fexpr, env, ir)?;
                    let cv = self.coerce_val(fv, &fdef.ty, ir);
                    let next = self.tmp();
                    ir.push_str(&format!(
                        "  {} = insertvalue %struct.{} {}, {} {}, {}\n",
                        next,
                        name,
                        agg,
                        self.llvm_ty(&fdef.ty),
                        cv.reg,
                        idx
                    ));
                    agg = next;
                }
                Ok(LlvmVal {
                    reg: agg,
                    ty: TypeExpr::Named(name.clone()),
                })
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let ts = self.typestates[typestate].clone();
                let vidx = ts
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("missing variant {}.{}", typestate, variant))?;
                let vdef = ts.variants[vidx].clone();
                let _max_f = self.ts_max_fields(typestate);
                let init = self.tmp();
                ir.push_str(&format!(
                    "  {} = insertvalue %ts.{} zeroinitializer, i64 {}, 0\n",
                    init, typestate, vidx
                ));
                let mut agg = init;
                for (fidx, fdef) in vdef.fields.iter().enumerate() {
                    if let Some((_, fexpr)) = fields.iter().find(|(k, _)| k == &fdef.name) {
                        let fv = self.emit_expr(fexpr, env, ir)?;
                        let boxed = self.box_ty_to_i64(&fv.reg, &fdef.ty, ir);
                        let next = self.tmp();
                        ir.push_str(&format!(
                            "  {} = insertvalue %ts.{} {}, i64 {}, 1, {}\n",
                            next, typestate, agg, boxed, fidx
                        ));
                        agg = next;
                    }
                }
                Ok(LlvmVal {
                    reg: agg,
                    ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                })
            }
            Expr::Call { callee, args, .. } => {
                if (callee == "secret" || callee == "taint") && args.len() == 1 {
                    return self.emit_expr(&args[0].expr, env, ir);
                }
                if callee == "assert" && args.len() == 1 {
                    let c = self.emit_expr(&args[0].expr, env, ir)?;
                    let l_ok = self.lbl("assert_ok");
                    let l_fail = self.lbl("assert_fail");
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n  call void @exit(i32 102)\n  unreachable\n\n{}:\n",
                        c.reg, l_ok, l_fail, l_fail, l_ok
                    ));
                    return Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    });
                }
                if callee == "assert_eq" && args.len() == 2 {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let cmp = self.tmp();
                    let l_ok = self.lbl("assert_ok");
                    let l_fail = self.lbl("assert_fail");
                    if a.ty == TypeExpr::F64 {
                        ir.push_str(&format!(
                            "  {} = fcmp oeq double {}, {}\n",
                            cmp, a.reg, b.reg
                        ));
                    } else {
                        ir.push_str(&format!("  {} = icmp eq i64 {}, {}\n", cmp, a.reg, b.reg));
                    }
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n  call void @exit(i32 102)\n  unreachable\n\n{}:\n",
                        cmp, l_ok, l_fail, l_fail, l_ok
                    ));
                    return Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    });
                }
                if let Some(ef) = self.extern_fns.get(callee).cloned() {
                    let mut arg_strs = Vec::new();
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &param.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&param.ty), cv.reg));
                    }
                    if ef.ret_ty == TypeExpr::Unit {
                        ir.push_str(&format!("  call void @{}({})\n", ef.name, arg_strs.join(", ")));
                        return Ok(LlvmVal { reg: "0".into(), ty: TypeExpr::Unit });
                    }
                    let rty = self.llvm_ty(&ef.ret_ty);
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call {} @{}({})\n",
                        out,
                        rty,
                        ef.name,
                        arg_strs.join(", ")
                    ));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: ef.ret_ty,
                    });
                }
                let target = self
                    .fns
                    .get(callee)
                    .cloned()
                    .ok_or_else(|| format!("codegen: unknown fn '{}'", callee))?;
                let mut arg_strs = Vec::new();
                for (arg, param) in args.iter().zip(target.params.iter()) {
                    if param.mode == ParamMode::Mut {
                        if let Expr::Var(vname, _) = &arg.expr {
                            let slot = env
                                .get(vname)
                                .ok_or_else(|| format!("codegen: unknown mut var '{}'", vname))?;
                            arg_strs.push(format!("ptr {}", slot.ptr_reg));
                        } else {
                            return Err("codegen: mut arg must be a variable".into());
                        }
                    } else {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &param.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&param.ty), cv.reg));
                    }
                }
                let rty = self.llvm_ty(&target.ret_ty);
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {} = call {} @axiom_fn_{}({})\n",
                    out,
                    rty,
                    callee,
                    arg_strs.join(", ")
                ));
                Ok(LlvmVal {
                    reg: out,
                    ty: target.ret_ty,
                })
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => match (receiver.as_str(), method.as_str()) {
                ("Clock", "now") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_clock_now()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Clock", "elapsed_us") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_timer_us()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "len") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_len(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "eq") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_eq(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, a.reg, b.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "contains") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_contains(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, a.reg, b.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "concat") => {
                    let a = self.emit_expr(&args[0].expr, env, ir)?;
                    let b = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_concat(ptr {}, ptr {})\n",
                        out, a.reg, b.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "to_u64") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_to_u64(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let en = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_slice(ptr {}, i64 {}, i64 {})\n",
                        out, s.reg, st.reg, en.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "trim") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_trim(ptr {})\n",
                        out, s.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Str", "starts_with") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let p = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_starts_with(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, s.reg, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "ends_with") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let p = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_ends_with(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, s.reg, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "replace") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let f = self.emit_expr(&args[1].expr, env, ir)?;
                    let t = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_str_replace(ptr {}, ptr {}, ptr {})\n",
                        out, s.reg, f.reg, t.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Time", "now_ms") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_time_now_ms()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Time", "now_ns") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_time_now_ns()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Fs", "read_text") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_fs_read_text(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Fs", "write_text") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_fs_write_text(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                        raw, p.reg, c.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Json", "parse") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_json_parse(ptr {})\n",
                        out, j.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("JsonDoc".into()),
                    })
                }
                ("Json", "get_u64") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let k = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_json_get_u64(ptr {}, ptr {})\n",
                        out, j.reg, k.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                    })
                }
                ("Json", "get_str") => {
                    let j = self.emit_expr(&args[0].expr, env, ir)?;
                    let k = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_json_get_str(ptr {}, ptr {})\n",
                        out, j.reg, k.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Str", "byte_at") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let i = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_str_byte_at(ptr {}, i64 {})\n",
                        out, s.reg, i.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Str", "eq_slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let ln = self.emit_expr(&args[2].expr, env, ir)?;
                    let lit = self.emit_expr(&args[3].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_str_eq_slice(ptr {}, i64 {}, i64 {}, ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, s.reg, st.reg, ln.reg, lit.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Str", "slice_eq") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let s1 = self.emit_expr(&args[1].expr, env, ir)?;
                    let l1 = self.emit_expr(&args[2].expr, env, ir)?;
                    let s2 = self.emit_expr(&args[3].expr, env, ir)?;
                    let l2 = self.emit_expr(&args[4].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_str_slice_eq(ptr {}, i64 {}, i64 {}, i64 {}, i64 {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, s.reg, s1.reg, l1.reg, s2.reg, l2.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Io", "argc") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_io_argc()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Io", "arg") => {
                    let idx = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_arg(i64 {})\n",
                        out, idx.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "read_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_read_file(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "read_sibling") => {
                    let bp = self.emit_expr(&args[0].expr, env, ir)?;
                    let s = self.emit_expr(&args[1].expr, env, ir)?;
                    let st = self.emit_expr(&args[2].expr, env, ir)?;
                    let ln = self.emit_expr(&args[3].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_io_read_sibling(ptr {}, ptr {}, i64 {}, i64 {})\n",
                        out, bp.reg, s.reg, st.reg, ln.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Io", "check_z3_buf") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_io_check_z3_buf()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Out", "reset") => {
                    ir.push_str("  call void @axiom_out_reset()\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "str") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_str(ptr {})\n", s.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "u64") => {
                    let v = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_u64(i64 {})\n", v.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "byte") => {
                    let v = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_out_byte(i64 {})\n", v.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "snapshot") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_out_snapshot()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Str,
                    })
                }
                ("Out", "sign_macho") => {
                    let lim = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_sign_macho(i64 {})\n",
                        lim.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "append_cert") => {
                    let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                    let cnt = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_append_cert(ptr {}, i64 {})\n",
                        tgt.reg, cnt.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "slice") => {
                    let s = self.emit_expr(&args[0].expr, env, ir)?;
                    let st = self.emit_expr(&args[1].expr, env, ir)?;
                    let ln = self.emit_expr(&args[2].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_out_slice(ptr {}, i64 {}, i64 {})\n",
                        s.reg, st.reg, ln.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Out", "len") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_out_len()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Out", "write_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_out_write_file(ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                ("Out", "write_exec_file") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let raw = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i8 @axiom_out_write_exec_file(ptr {})\n\
                           {} = icmp ne i8 {}, 0\n",
                        raw, p.reg, out, raw
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                (tbl, "clear") if self.tables.contains_key(tbl) => {
                    ir.push_str(&format!("  store i64 0, ptr @tbl_{}_len\n", tbl));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Rand", "next_u64") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_rng_next()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("AuditLog", "record") => {
                    for a in args {
                        let _ = self.emit_expr(&a.expr, env, ir)?;
                    }
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @__axiom_audit_next()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Gpu", "matmul_f32") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f32(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16_relu") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16_relu(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "matmul_f16_gelu") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_matmul_f16_gelu(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "rmsnorm") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_rmsnorm(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "mlp_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_mlp_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "softmax") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_softmax(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "flash_attention_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_flash_attention_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "transformer_block_f16") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_transformer_block_f16(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Gpu", "gemv_q4_f16") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call double @axiom_gpu_gemv_q4_f16(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                ("Net", "http_serve") => {
                    let port = self.emit_expr(&args[0].expr, env, ir)?;
                    let body = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_net_http_serve_bg(i64 {}, ptr {})\n",
                        out, port.reg, body.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Net", "http_get") => {
                    let host = self.emit_expr(&args[0].expr, env, ir)?;
                    let port = self.emit_expr(&args[1].expr, env, ir)?;
                    let path = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_net_http_get(ptr {}, i64 {}, ptr {})\n",
                        out, host.reg, port.reg, path.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Net", "http_post") => {
                    let host = self.emit_expr(&args[0].expr, env, ir)?;
                    let port = self.emit_expr(&args[1].expr, env, ir)?;
                    let path = self.emit_expr(&args[2].expr, env, ir)?;
                    let body = self.emit_expr(&args[3].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_net_http_post(ptr {}, i64 {}, ptr {}, ptr {})\n",
                        out, host.reg, port.reg, path.reg, body.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                    })
                }
                ("Vec", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec".into()),
                    })
                }
                ("Vec", "new_f64") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec<f64>".into()),
                    })
                }
                ("Vec", "new_str") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_vec_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Vec<str>".into()),
                    })
                }
                ("Map", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_map_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Map".into()),
                    })
                }
                ("Map", "new_str") | ("StrMap", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_smap_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Map<str,u64>".into()),
                    })
                }
                ("Channel", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_chan_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Channel".into()),
                    })
                }
                (recv, "new") if recv.starts_with("Channel<") && recv.ends_with('>') => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_chan_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named(recv.to_string()),
                    })
                }
                (recv, "new") if recv.starts_with("Map<") && recv.ends_with('>') => {
                    let out = self.tmp();
                    let sym = if recv.starts_with("Map<str,") {
                        "axiom_smap_new"
                    } else {
                        "axiom_map_new"
                    };
                    ir.push_str(&format!("  {} = call ptr @{}()\n", out, sym));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named(recv.to_string()),
                    })
                }
                ("Ctx", "alloc") => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_ctx_alloc(i64 {})\n",
                        out, n.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Ctx".into()),
                    })
                }
                ("Ctx", "set") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let idx = self.emit_expr(&args[1].expr, env, ir)?;
                    let val = self.emit_expr(&args[2].expr, env, ir)?;
                    let boxed = self.box_ty_to_i64(&val.reg, &val.ty, ir);
                    ir.push_str(&format!(
                        "  call void @axiom_ctx_set(ptr {}, i64 {}, i64 {})\n",
                        p.reg, idx.reg, boxed
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Ctx", m)
                    if matches!(m, "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr") =>
                {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let idx = self.emit_expr(&args[1].expr, env, ir)?;
                    let raw = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_ctx_get(ptr {}, i64 {})\n",
                        raw, p.reg, idx.reg
                    ));
                    let target_ty = match m {
                        "get_f64" => TypeExpr::F64,
                        "get_i64" => TypeExpr::I64,
                        "get_bool" => TypeExpr::Bool,
                        "get_ptr" => TypeExpr::Named("Ctx".into()),
                        _ => TypeExpr::U64,
                    };
                    let unboxed = self.unbox_i64_to_ty(&raw, &target_ty, ir);
                    Ok(LlvmVal {
                        reg: unboxed,
                        ty: target_ty,
                    })
                }
                ("Ctx", "free") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!("  call void @axiom_ctx_free(ptr {})\n", p.reg));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Task", "spawn") => {
                    let wname = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: Task.spawn expects worker fn name".into()),
                    };
                    let ctx = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @axiom_spawn_task(ptr @axiom_fn_{}, ptr {})\n",
                        wname, ctx.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Task", "join_all") => {
                    ir.push_str("  call void @axiom_spawn_wait_all()\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                ("Tensor", "zeros") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_zeros(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "fill") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let v = self.emit_expr(&args[2].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_fill(i64 {}, i64 {}, double {})\n",
                        out, r.reg, c.reg, v.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "arange") => {
                    let r = self.emit_expr(&args[0].expr, env, ir)?;
                    let c = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_arange(i64 {}, i64 {})\n",
                        out, r.reg, c.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("Tensor", "load_gguf") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_tensor_load_gguf(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tensor".into()),
                    })
                }
                ("KvCache", "new") => {
                    let ms = self.emit_expr(&args[0].expr, env, ir)?;
                    let hd = self.emit_expr(&args[1].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_kv_new(i64 {}, i64 {})\n",
                        out, ms.reg, hd.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("KvCache".into()),
                    })
                }
                ("HttpRouter", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_http_router_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("HttpRouter".into()),
                    })
                }
                ("Gguf", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_gguf_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Gguf".into()),
                    })
                }
                ("Gguf", "open") => {
                    let p = self.emit_expr(&args[0].expr, env, ir)?;
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call ptr @axiom_gguf_open(ptr {})\n",
                        out, p.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Gguf".into()),
                    })
                }
                ("Arena", "freed_bytes") => {
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @axiom_arena_freed_bytes()\n",
                        out
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Mem", "live_allocs") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_mem_live_allocs()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Mem", "freed_allocs") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call i64 @axiom_mem_freed_allocs()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                ("Tokenizer", "new") => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @axiom_tokenizer_new()\n", out));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Named("Tokenizer".into()),
                    })
                }
                ("Console", "print") => {
                    for (idx, a) in args.iter().enumerate() {
                        if idx > 0 {
                            ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_sp)\n");
                        }
                        let v = self.emit_expr(&a.expr, env, ir)?;
                        let lty = self.llvm_ty(&v.ty);
                        if lty == "ptr" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_str, ptr {})\n",
                                v.reg
                            ));
                        } else if lty == "double" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_f64, double {})\n",
                                v.reg
                            ));
                        } else if lty == "i64" {
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                v.reg
                            ));
                        } else if lty == "i1" {
                            let ext = self.tmp();
                            ir.push_str(&format!("  {} = zext i1 {} to i64\n", ext, v.reg));
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                ext
                            ));
                        } else {
                            // Typestate tag summary
                            let tag = self.tmp();
                            ir.push_str(&format!(
                                "  {} = extractvalue {} {}, 0\n",
                                tag, lty, v.reg
                            ));
                            ir.push_str(&format!(
                                "  call i32 (ptr, ...) @printf(ptr @.fmt_u64, i64 {})\n",
                                tag
                            ));
                        }
                    }
                    ir.push_str("  call i32 (ptr, ...) @printf(ptr @.fmt_nl)\n");
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "insert") if self.tables.contains_key(tbl) => {
                    let tdef = self.tables[tbl].clone();
                    let mut arg_strs = Vec::new();
                    for (arg, col) in args.iter().zip(tdef.fields.iter()) {
                        let v = self.emit_expr(&arg.expr, env, ir)?;
                        let cv = self.coerce_val(v, &col.ty, ir);
                        arg_strs.push(format!("{} {}", self.llvm_ty(&col.ty), cv.reg));
                    }
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = call i64 @__axiom_tbl_{}_insert({})\n",
                        out,
                        tbl,
                        arg_strs.join(", ")
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Key(tbl.into()),
                    })
                }
                (tbl, "len") if self.tables.contains_key(tbl) => {
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = load i64, ptr @tbl_{}_len\n", out, tbl));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "reserve") if self.tables.contains_key(tbl) => {
                    let cap = self.emit_expr(&args[0].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @__axiom_tbl_{}_reserve(i64 {})\n",
                        tbl, cap.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "fill_seq") if self.tables.contains_key(tbl) => {
                    let n = self.emit_expr(&args[0].expr, env, ir)?;
                    let start = self.emit_expr(&args[1].expr, env, ir)?;
                    ir.push_str(&format!(
                        "  call void @__axiom_tbl_{}_fill_seq(i64 {}, i64 {})\n",
                        tbl, n.reg, start.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "sum") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: sum expects column ident".into()),
                    };
                    let ptr = self.tmp();
                    let len = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           {} = call i64 @axiom_parallel_sum_u64(ptr {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, out, ptr, len
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "add_all") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: add_all expects column ident".into()),
                    };
                    let delta = self.emit_expr(&args[1].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_map_u64(ptr {}, i64 {}, i64 1, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, delta.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "map_gpu") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: map_gpu expects column ident".into()),
                    };
                    let mul = self.emit_expr(&args[1].expr, env, ir)?;
                    let add = self.emit_expr(&args[2].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_map_u64(ptr {}, i64 {}, i64 {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, mul.reg, add.reg
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "map_reduce_sum_gpu") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: map_reduce_sum_gpu expects column ident".into()),
                    };
                    let mul = self.emit_expr(&args[1].expr, env, ir)?;
                    let add = self.emit_expr(&args[2].expr, env, ir)?;
                    let ptr = self.tmp();
                    let len = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           {} = call i64 @axiom_gpu_map_reduce_sum_u64(ptr {}, i64 {}, i64 {}, i64 {})\n",
                        ptr, tbl, col_name, len, tbl, out, ptr, len, mul.reg, add.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::U64,
                    })
                }
                (tbl, "gpu_apply") if self.tables.contains_key(tbl) => {
                    let col_name = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply expects column ident".into()),
                    };
                    let gpu_fn_name = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply expects @gpu fn name".into()),
                    };
                    let gfn = self
                        .fns
                        .get(&gpu_fn_name)
                        .cloned()
                        .ok_or_else(|| format!("codegen: unknown @gpu fn '{}'", gpu_fn_name))?;
                    let compiled = compile_gpu_fn_to_msl(&gfn)?;
                    if !self.metal_kernels.contains(&compiled.kernel_name) {
                        self.metal_kernels.push(compiled.kernel_name.clone());
                    }
                    let msl_sym = self.intern_str(&compiled.msl_source);
                    let kname_sym = self.intern_str(&compiled.kernel_name);
                    let arg1_reg = if let Some(a2) = args.get(2) {
                        self.emit_expr(&a2.expr, env, ir)?.reg
                    } else {
                        "0".to_string()
                    };
                    let ptr = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_run_custom_msl(ptr {}, i64 {}, i64 {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                        ptr, tbl, col_name, len, tbl, ptr, len, arg1_reg, msl_sym, kname_sym, gpu_fn_name
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                (tbl, "gpu_apply2") if self.tables.contains_key(tbl) => {
                    let col_a = match args.first().map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects first column ident".into()),
                    };
                    let col_b = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects second column ident".into()),
                    };
                    let gpu_fn_name = match args.get(2).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => return Err("codegen: gpu_apply2 expects @gpu fn name".into()),
                    };
                    let gfn = self
                        .fns
                        .get(&gpu_fn_name)
                        .cloned()
                        .ok_or_else(|| format!("codegen: unknown @gpu fn '{}'", gpu_fn_name))?;
                    let compiled = crate::backend::codegen_metal::compile_gpu_fn2_to_msl(&gfn)?;
                    if !self.metal_kernels.contains(&compiled.kernel_name) {
                        self.metal_kernels.push(compiled.kernel_name.clone());
                    }
                    let msl_sym = self.intern_str(&compiled.msl_source);
                    let kname_sym = self.intern_str(&compiled.kernel_name);
                    let arg1_reg = if let Some(a3) = args.get(3) {
                        self.emit_expr(&a3.expr, env, ir)?.reg
                    } else {
                        "0".to_string()
                    };
                    let ptr_a = self.tmp();
                    let ptr_b = self.tmp();
                    let len = self.tmp();
                    ir.push_str(&format!(
                        "  {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load ptr, ptr @tbl_{}_col_{}\n\
                           {} = load i64, ptr @tbl_{}_len\n\
                           call void @axiom_gpu_run_custom_msl2(ptr {}, ptr {}, i64 {}, i64 {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                        ptr_a, tbl, col_a, ptr_b, tbl, col_b, len, tbl, ptr_a, ptr_b, len, arg1_reg, msl_sym, kname_sym, gpu_fn_name
                    ));
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                _ if method == "__drop" && env.contains_key(receiver) => {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let sym = match &env[receiver].ty {
                        TypeExpr::Named(n) if n.starts_with("Channel<") => Some("axiom_chan_drop"),
                        TypeExpr::Named(n) if n.starts_with("Map<str,") => Some("axiom_smap_drop"),
                        TypeExpr::Named(n) if n.starts_with("Map<") => Some("axiom_map_drop"),
                        TypeExpr::Named(n) => match n.as_str() {
                            "Vec" | "Vec<f64>" | "Vec<str>" => Some("axiom_vec_drop"),
                            "Map" => Some("axiom_map_drop"),
                            "Map<str,u64>" | "Map<str, u64>" | "StrMap" => Some("axiom_smap_drop"),
                            "Channel" => Some("axiom_chan_drop"),
                            "Tensor" => Some("axiom_tensor_drop"),
                            "KvCache" => Some("axiom_kv_drop"),
                            "Gguf" => Some("axiom_gguf_drop"),
                            "HttpRouter" => Some("axiom_http_router_drop"),
                            "Tokenizer" => Some("axiom_tokenizer_drop"),
                            "JsonDoc" => Some("axiom_json_doc_drop"),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(dsym) = sym {
                        let h = self.tmp();
                        ir.push_str(&format!(
                            "  {} = load ptr, ptr {}\n  call void @{}(ptr {})\n",
                            h, slot_ptr, dsym, h
                        ));
                    }
                    Ok(LlvmVal {
                        reg: "0".into(),
                        ty: TypeExpr::Unit,
                    })
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            self.emit_inline_vec_push(&h, &v.reg, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let val = self.emit_expr(&args[1].expr, env, ir)?;
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &val.reg,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "pop" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_vec_pop(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_vec_sum(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Map".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "set" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_map_set(ptr {}, i64 {}, i64 {})\n",
                                h, k.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_map_get(ptr {}, i64 {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_map_has(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_map_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "remove" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_map_remove(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        _ => Err(format!("codegen: unknown Map method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec<f64>".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::F64, ir);
                            self.emit_inline_vec_push(&h, &bits, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = bitcast i64 {} to double\n", out, raw));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::F64, ir);
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &bits,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_vec_sum_f64(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec<f64> method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Vec<str>".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "push" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::Str, ir);
                            self.emit_inline_vec_push(&h, &bits, ir);
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" | "get_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.emit_inline_vec_get(
                                &h,
                                &idx.reg,
                                method == "get_unchecked",
                                ir,
                            );
                            let out = self.tmp();
                            ir.push_str(&format!("  {} = inttoptr i64 {} to ptr\n", out, raw));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Str,
                            })
                        }
                        "set" | "set_unchecked" => {
                            let idx = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let bits = self.box_ty_to_i64(&v.reg, &TypeExpr::Str, ir);
                            self.emit_inline_vec_set(
                                &h,
                                &idx.reg,
                                &bits,
                                method == "set_unchecked",
                                ir,
                            );
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.emit_inline_vec_len(&h, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Vec<str> method '{}'", method)),
                    }
                }
                _ if env.get(receiver).is_some_and(|s| {
                    matches!(&s.ty, TypeExpr::Named(n) if crate::verify::check::parse_map_kv_tys(n).is_some())
                }) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let (kty, vty) = match &env[receiver].ty {
                        TypeExpr::Named(n) => {
                            crate::verify::check::parse_map_kv_tys(n).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    let is_str_key = kty == TypeExpr::Str;
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "set" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            let vboxed = self.box_ty_to_i64(&v.reg, &vty, ir);
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  call void @axiom_smap_set(ptr {}, ptr {}, i64 {})\n",
                                    h, k.reg, vboxed
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  call void @axiom_map_set(ptr {}, i64 {}, i64 {})\n",
                                    h, k.reg, vboxed
                                ));
                            }
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_get(ptr {}, ptr {})\n",
                                    raw, h, k.reg
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_map_get(ptr {}, i64 {})\n",
                                    raw, h, k.reg
                                ));
                            }
                            let out = self.unbox_i64_to_ty(&raw, &vty, ir);
                            Ok(LlvmVal { reg: out, ty: vty })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_has(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i8 @axiom_map_has(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            }
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "remove" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            if is_str_key {
                                ir.push_str(&format!(
                                    "  {} = call i64 @axiom_smap_remove(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            } else {
                                ir.push_str(&format!(
                                    "  {} = call i8 @axiom_map_remove(ptr {}, i64 {})\n  {} = icmp ne i8 {}, 0\n",
                                    raw, h, k.reg, out, raw
                                ));
                            }
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            let sym = if is_str_key {
                                "axiom_smap_len"
                            } else {
                                "axiom_map_len"
                            };
                            ir.push_str(&format!("  {} = call i64 @{}(ptr {})\n", out, sym, h));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Map method '{}'", method)),
                    }
                }
                _ if env.get(receiver).is_some_and(|s| {
                    matches!(&s.ty, TypeExpr::Named(n) if crate::verify::check::parse_channel_elem_ty(n).is_some())
                }) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let elem_ty = match &env[receiver].ty {
                        TypeExpr::Named(n) => {
                            crate::verify::check::parse_channel_elem_ty(n).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "__retain" => {
                            ir.push_str(&format!("  call void @axiom_chan_retain(ptr {})\n", h));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "send" => {
                            let v = self.emit_expr(&args[0].expr, env, ir)?;
                            let boxed = self.box_ty_to_i64(&v.reg, &elem_ty, ir);
                            ir.push_str(&format!(
                                "  call void @axiom_chan_send(ptr {}, i64 {})\n",
                                h, boxed
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "recv" => {
                            let raw = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_chan_recv(ptr {})\n",
                                raw, h
                            ));
                            let out = self.unbox_i64_to_ty(&raw, &elem_ty, ir);
                            Ok(LlvmVal {
                                reg: out,
                                ty: elem_ty,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_chan_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Channel method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Tensor".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "rows" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_rows(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "cols" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_cols(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "get" => {
                            let r = self.emit_expr(&args[0].expr, env, ir)?;
                            let c = self.emit_expr(&args[1].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_get(ptr {}, i64 {}, i64 {})\n",
                                out, h, r.reg, c.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "set" => {
                            let r = self.emit_expr(&args[0].expr, env, ir)?;
                            let c = self.emit_expr(&args[1].expr, env, ir)?;
                            let v = self.emit_expr(&args[2].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_tensor_set(ptr {}, i64 {}, i64 {}, double {})\n",
                                h, r.reg, c.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "sum" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_sum(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "add" => {
                            let b = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_add(ptr {}, ptr {})\n",
                                out, h, b.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "matmul" => {
                            let b = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_matmul(ptr {}, ptr {})\n",
                                out, h, b.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "gelu" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_gelu(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "softmax" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_softmax(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "rmsnorm" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_rmsnorm(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "mse_loss" => {
                            let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call double @axiom_tensor_mse_loss(ptr {}, ptr {})\n",
                                out, h, tgt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::F64,
                            })
                        }
                        "backward_mse" => {
                            let tgt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_backward_mse(ptr {}, ptr {})\n",
                                out, h, tgt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "linear_backward_w" => {
                            let dy = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_linear_backward_w(ptr {}, ptr {})\n",
                                out, h, dy.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "sgd_step" => {
                            let g = self.emit_expr(&args[0].expr, env, ir)?;
                            let lr = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_tensor_sgd_step(ptr {}, ptr {}, double {})\n",
                                h, g.reg, lr.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "save_gguf" => {
                            let p = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_save_gguf(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                raw, h, p.reg, out, raw
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "quantize_q4" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_quantize_q4(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "matmul_q4" => {
                            let x = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_matmul_q4(ptr {}, ptr {})\n",
                                out, h, x.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "transpose" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_transpose(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "silu" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_silu(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "rope" => {
                            let pos = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tensor_rope(ptr {}, i64 {})\n",
                                out, h, pos.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        "argmax" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tensor_argmax(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown Tensor method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("KvCache".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "append" => {
                            let kt = self.emit_expr(&args[0].expr, env, ir)?;
                            let vt = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_kv_append(ptr {}, ptr {}, ptr {})\n",
                                h, kt.reg, vt.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_kv_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "attend" => {
                            let qt = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_kv_attend(ptr {}, ptr {})\n",
                                out, h, qt.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        _ => Err(format!("codegen: unknown KvCache method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("HttpRouter".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "route" => {
                            let path = self.emit_expr(&args[0].expr, env, ir)?;
                            let body = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route(ptr {}, ptr {}, ptr {})\n",
                                h, path.reg, body.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "route_method" => {
                            let m = self.emit_expr(&args[0].expr, env, ir)?;
                            let path = self.emit_expr(&args[1].expr, env, ir)?;
                            let body = self.emit_expr(&args[2].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route_method(ptr {}, ptr {}, ptr {}, ptr {})\n",
                                h, m.reg, path.reg, body.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "route_fn" => {
                            let m = self.emit_expr(&args[0].expr, env, ir)?;
                            let path = self.emit_expr(&args[1].expr, env, ir)?;
                            let fn_name = match &args[2].expr {
                                Expr::Var(n, _) => n.clone(),
                                _ => {
                                    return Err(
                                        "codegen: HttpRouter.route_fn expects a function name"
                                            .into(),
                                    )
                                }
                            };
                            ir.push_str(&format!(
                                "  call void @axiom_http_router_route_fn(ptr {}, ptr {}, ptr {}, ptr @axiom_fn_{})\n",
                                h, m.reg, path.reg, fn_name
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "serve" => {
                            let port = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_http_router_serve(ptr {}, i64 {})\n",
                                out, h, port.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "serve_async" => {
                            let port = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_http_router_serve_async(ptr {}, i64 {})\n",
                                out, h, port.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        _ => Err(format!("codegen: unknown HttpRouter method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Gguf".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "add_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let tp = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_add_tensor(ptr {}, ptr {}, ptr {})\n",
                                h, nm.reg, tp.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "add_q4_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let tp = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_add_q4_tensor(ptr {}, ptr {}, ptr {})\n",
                                h, nm.reg, tp.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "set_meta_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let v = self.emit_expr(&args[1].expr, env, ir)?;
                            ir.push_str(&format!(
                                "  call void @axiom_gguf_set_meta_u64(ptr {}, ptr {}, i64 {})\n",
                                h, k.reg, v.reg
                            ));
                            Ok(LlvmVal {
                                reg: "0".into(),
                                ty: TypeExpr::Unit,
                            })
                        }
                        "get_meta_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_get_meta_u64(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "save" => {
                            let p = self.emit_expr(&args[0].expr, env, ir)?;
                            let raw = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_save(ptr {}, ptr {})\n  {} = icmp ne i64 {}, 0\n",
                                raw, h, p.reg, out, raw
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "count" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_gguf_count(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "get_tensor" => {
                            let nm = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_gguf_get_tensor(ptr {}, ptr {})\n",
                                out, h, nm.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Tensor".into()),
                            })
                        }
                        _ => Err(format!("codegen: unknown Gguf method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("JsonDoc".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "is_valid" => {
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_is_valid(ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "len" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_json_doc_len(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "has" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_has(ptr {}, ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        "get_u64" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_json_doc_get_u64(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                            })
                        }
                        "get_str" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_json_doc_get_str(ptr {}, ptr {})\n",
                                out, h, k.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            })
                        }
                        "get_bool" => {
                            let k = self.emit_expr(&args[0].expr, env, ir)?;
                            let b8 = self.tmp();
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i8 @axiom_json_doc_get_bool(ptr {}, ptr {})\n  {} = icmp ne i8 {}, 0\n",
                                b8, h, k.reg, out, b8
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Bool,
                            })
                        }
                        _ => Err(format!("codegen: unknown JsonDoc method '{}'", method)),
                    }
                }
                _ if env
                    .get(receiver)
                    .is_some_and(|s| s.ty == TypeExpr::Named("Tokenizer".into())) =>
                {
                    let slot_ptr = env[receiver].ptr_reg.clone();
                    let h = self.tmp();
                    ir.push_str(&format!("  {} = load ptr, ptr {}\n", h, slot_ptr));
                    match method.as_str() {
                        "add_token" => {
                            let piece = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tokenizer_add_token(ptr {}, ptr {})\n",
                                out, h, piece.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "vocab_size" => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call i64 @axiom_tokenizer_vocab_size(ptr {})\n",
                                out, h
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::U64,
                            })
                        }
                        "encode" => {
                            let text = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tokenizer_encode(ptr {}, ptr {})\n",
                                out, h, text.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Named("Vec".into()),
                            })
                        }
                        "decode" => {
                            let ids = self.emit_expr(&args[0].expr, env, ir)?;
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_tokenizer_decode(ptr {}, ptr {})\n",
                                out, h, ids.reg
                            ));
                            Ok(LlvmVal {
                                reg: out,
                                ty: TypeExpr::Str,
                            })
                        }
                        _ => Err(format!("codegen: unknown Tokenizer method '{}'", method)),
                    }
                }
                _ => Err(format!(
                    "codegen: unsupported method {}.{}",
                    receiver, method
                )),
            },
            Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. } => self.emit_expr(inner, env, ir),
            Expr::TierRpc { body, .. } => {
                let (_, tail) = self.emit_block(body, env, ir)?;
                Ok(tail.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::Unit,
                }))
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let sv = self.emit_expr(scrutinee, env, ir)?;
                let sv_lty = self.llvm_ty(&sv.ty);
                let discr = if sv_lty.starts_with("%ts.") {
                    let t = self.tmp();
                    ir.push_str(&format!(
                        "  {} = extractvalue {} {}, 0\n",
                        t, sv_lty, sv.reg
                    ));
                    t
                } else if sv_lty == "i1" {
                    let t = self.tmp();
                    ir.push_str(&format!("  {} = zext i1 {} to i64\n", t, sv.reg));
                    t
                } else {
                    sv.reg.clone()
                };

                let res_slot = self.tmp();
                let l_end = self.lbl("match_end");
                ir.push_str(&format!(
                    "  {} = alloca i64\n  store i64 0, ptr {}\n",
                    res_slot, res_slot
                ));

                let mut res_ty = TypeExpr::U64;
                for arm in arms {
                    let l_body = self.lbl("match_arm");
                    let l_next = self.lbl("match_next");
                    let mut arm_env = env.clone();
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            ir.push_str(&format!("  br label %{}\n\n{}:\n", l_body, l_body));
                        }
                        Pattern::Bind(bname) => {
                            ir.push_str(&format!("  br label %{}\n\n{}:\n", l_body, l_body));
                            let bslot = self.tmp();
                            ir.push_str(&format!(
                                "  {} = alloca {}\n  store {} {}, ptr {}\n",
                                bslot, sv_lty, sv_lty, sv.reg, bslot
                            ));
                            arm_env.insert(
                                bname.clone(),
                                LocalSlot {
                                    ptr_reg: bslot,
                                    ty: sv.ty.clone(),
                                },
                            );
                        }
                        Pattern::Int(n) => {
                            let cmp = self.tmp();
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, n, cmp, l_body, l_next, l_body
                            ));
                        }
                        Pattern::Bool(b) => {
                            let cmp = self.tmp();
                            let bv = if *b { 1 } else { 0 };
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, bv, cmp, l_body, l_next, l_body
                            ));
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            let ts = self.typestates.get(typestate).ok_or_else(|| {
                                format!("codegen: unknown enum/typestate {}", typestate)
                            })?;
                            let vidx = ts
                                .variants
                                .iter()
                                .position(|v| &v.name == variant)
                                .ok_or_else(|| {
                                    format!("codegen: unknown variant {}.{}", typestate, variant)
                                })?;
                            let cmp = self.tmp();
                            ir.push_str(&format!(
                                "  {} = icmp eq i64 {}, {}\n  br i1 {}, label %{}, label %{}\n\n{}:\n",
                                cmp, discr, vidx, cmp, l_body, l_next, l_body
                            ));
                            if let Some(bname) = bind {
                                let bslot = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = alloca {}\n  store {} {}, ptr {}\n",
                                    bslot, sv_lty, sv_lty, sv.reg, bslot
                                ));
                                arm_env.insert(
                                    bname.clone(),
                                    LocalSlot {
                                        ptr_reg: bslot,
                                        ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                                    },
                                );
                            }
                        }
                    }
                    if let Some(ref g) = arm.guard {
                        let gv = self.emit_expr(g, &mut arm_env, ir)?;
                        let l_guarded = self.lbl("match_guard_ok");
                        ir.push_str(&format!(
                            "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                            gv.reg, l_guarded, l_next, l_guarded
                        ));
                    }
                    let aval = self.emit_expr(&arm.body, &mut arm_env, ir)?;
                    res_ty = aval.ty.clone();
                    let boxed = self.box_ty_to_i64(&aval.reg, &aval.ty, ir);
                    ir.push_str(&format!(
                        "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                        boxed, res_slot, l_end, l_next
                    ));
                }
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_end, l_end));
                let raw = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", raw, res_slot));
                let unboxed = self.unbox_i64_to_ty(&raw, &res_ty, ir);
                Ok(LlvmVal {
                    reg: unboxed,
                    ty: res_ty,
                })
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.emit_expr(cond, env, ir)?;
                let l_then = self.lbl("ife_t");
                let l_else = self.lbl("ife_e");
                let l_end = self.lbl("ife_end");
                let res_slot = self.tmp();
                ir.push_str(&format!("  {} = alloca i64\n", res_slot));
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    c.reg, l_then, l_else, l_then
                ));
                let mut t_env = env.clone();
                let (_, tv) = self.emit_block(then_blk, &mut t_env, ir)?;
                let tv_val = tv.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::U64,
                });
                let tb = self.box_ty_to_i64(&tv_val.reg, &tv_val.ty, ir);
                ir.push_str(&format!(
                    "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                    tb, res_slot, l_end, l_else
                ));
                let mut e_env = env.clone();
                let (_, ev) = self.emit_block(else_blk, &mut e_env, ir)?;
                let ev_val = ev.unwrap_or(LlvmVal {
                    reg: "0".into(),
                    ty: TypeExpr::U64,
                });
                let eb = self.box_ty_to_i64(&ev_val.reg, &ev_val.ty, ir);
                ir.push_str(&format!(
                    "  store i64 {}, ptr {}\n  br label %{}\n\n{}:\n",
                    eb, res_slot, l_end, l_end
                ));
                let raw = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", raw, res_slot));
                let out = self.unbox_i64_to_ty(&raw, &tv_val.ty, ir);
                Ok(LlvmVal {
                    reg: out,
                    ty: tv_val.ty,
                })
            }
            Expr::FormatStr { parts, .. } => {
                let mut acc_reg: Option<String> = None;
                for p in parts {
                    let chunk = match p {
                        FormatPart::Lit(s) => self.intern_str(s),
                        FormatPart::Expr(pe) => {
                            let v = self.emit_expr(pe, env, ir)?;
                            let lty = self.llvm_ty(&v.ty);
                            if lty == "ptr" {
                                v.reg
                            } else if lty == "double" {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_f64_to_str(double {})\n",
                                    out, v.reg
                                ));
                                out
                            } else if lty == "i1" {
                                let ext = self.tmp();
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = zext i1 {} to i64\n  {} = call ptr @axiom_bool_to_str(i64 {})\n",
                                    ext, v.reg, out, ext
                                ));
                                out
                            } else if v.ty == TypeExpr::I64 {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_i64_to_str(i64 {})\n",
                                    out, v.reg
                                ));
                                out
                            } else {
                                let out = self.tmp();
                                ir.push_str(&format!(
                                    "  {} = call ptr @axiom_u64_to_str(i64 {})\n",
                                    out, v.reg
                                ));
                                out
                            }
                        }
                    };
                    acc_reg = Some(match acc_reg {
                        None => chunk,
                        Some(prev) => {
                            let out = self.tmp();
                            ir.push_str(&format!(
                                "  {} = call ptr @axiom_str_concat(ptr {}, ptr {})\n",
                                out, prev, chunk
                            ));
                            out
                        }
                    });
                }
                let final_reg = acc_reg.unwrap_or_else(|| self.intern_str(""));
                Ok(LlvmVal {
                    reg: final_reg,
                    ty: TypeExpr::Str,
                })
            }
            other => Err(format!("codegen: unsupported expr {:?}", other)),
        }
    }
}
