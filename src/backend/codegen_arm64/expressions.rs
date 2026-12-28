use super::*;

impl Arm64Emitter {
    pub(super) fn emit_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::IntLit(v, _) => {
                self.emit_imm64(*v as u64);
                Ok(())
            }
            Expr::FloatLit(bits, _) => {
                self.emit_imm64(*bits);
                Ok(())
            }
            Expr::BoolLit(b, _) => {
                self.emit_imm64(if *b { 1 } else { 0 });
                Ok(())
            }
            Expr::UnitLit(_) => {
                self.emit_imm64(0);
                Ok(())
            }
            Expr::StrLit(s, _) if self.jit_mode => {
                let cs = std::ffi::CString::new(s.as_str()).unwrap_or_default();
                let ptr = cs.as_ptr() as usize as u64;
                self.pinned_strings.push(cs);
                self.emit_imm64(ptr);
                Ok(())
            }
            Expr::Var(name, _) => {
                if let Some((_, fslots)) = self.lookup_struct_var(name) {
                    for (idx, (_, slot, _)) in fslots.iter().enumerate() {
                        self.emit_load_slot_into(*slot, idx as u32);
                    }
                    return Ok(());
                }
                if let Some((_, tag_slot, pay_slot)) = self.lookup_enum_var(name) {
                    self.emit_load_slot_into(tag_slot, 0);
                    self.emit_load_slot_into(pay_slot, 1);
                    return Ok(());
                }
                let (slot, _) = self.lookup_var(name).ok_or_else(|| {
                    format!("undefined variable `{}` in --fast ARM64 backend", name)
                })?;
                self.emit_load_slot(slot);
                Ok(())
            }
            Expr::StructLit { name, fields, .. } => {
                let def_fields = self
                    .struct_defs
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{}` in --fast ARM64 backend", name))?;
                if def_fields.is_empty() {
                    self.emit_imm64(0);
                    return Ok(());
                }
                for (fname, _) in &def_fields {
                    let (_, fexpr) = fields
                        .iter()
                        .find(|(n, _)| n == fname)
                        .ok_or_else(|| format!("missing struct field `{}.{}`", name, fname))?;
                    self.emit_expr(fexpr)?;
                    self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                }
                for ri in (0..def_fields.len()).rev() {
                    self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
                }
                Ok(())
            }
            Expr::FieldAccess { expr, field, .. } => {
                if let Expr::Var(vname, _) = expr.as_ref() {
                    if let Some((_, fslots)) = self.lookup_struct_var(vname) {
                        let (_, slot, _) = fslots
                            .iter()
                            .find(|(fnm, _, _)| fnm == field)
                            .ok_or_else(|| {
                                format!("unknown field `{}` on struct `{}`", field, vname)
                            })?;
                        self.emit_load_slot(*slot);
                        return Ok(());
                    }
                }
                if let Some(sname) = self.infer_expr_struct(expr) {
                    let def_fields = self.struct_defs.get(&sname).cloned().unwrap_or_default();
                    let fidx = def_fields
                        .iter()
                        .position(|(fnm, _)| fnm == field)
                        .ok_or_else(|| {
                            format!("unknown field `{}` on struct `{}`", field, sname)
                        })?;
                    self.emit_expr(expr)?;
                    if fidx != 0 {
                        self.emit(enc_mov_reg(0, fidx as u32));
                    }
                    return Ok(());
                }
                Err(format!(
                    "`--fast` direct ARM64 backend cannot access field `.{}` on non-struct expression",
                    field
                ))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let tag = self
                    .variant_tags
                    .get(&(typestate.clone(), variant.clone()))
                    .copied()
                    .ok_or_else(|| format!("unknown variant `{}::{}`", typestate, variant))?;
                if fields.len() > 1 {
                    return Err(format!(
                        "`--fast` backend supports at most 1 payload field on `{}::{}`",
                        typestate, variant
                    ));
                }
                if let Some((_, pexpr)) = fields.first() {
                    self.emit_expr(pexpr)?;
                    self.emit(enc_mov_reg(1, 0)); // payload in X1
                    self.emit_imm64(tag as u64); // tag in X0
                } else {
                    self.emit_imm64(tag as u64);
                    if self.payload_enums.contains(typestate) {
                        self.emit(0xd280_0001); // MOVZ X1, #0
                    }
                }
                Ok(())
            }
            Expr::Unary { op, expr, .. } => {
                let is_float = self.expr_kind(expr).is_float();
                self.emit_expr(expr)?;
                match op {
                    UnaryOp::Neg => {
                        if is_float {
                            self.emit(enc_fmov_d_from_x(0, 0));
                            self.emit(0x1e61_4000); // FNEG D0, D0
                            self.emit(enc_fmov_x_from_d(0, 0));
                        } else {
                            self.emit(enc_neg_reg(0, 0));
                        }
                    }
                    UnaryOp::Not => {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    }
                }
                Ok(())
            }
            Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => self.emit_expr(expr),
            Expr::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::And {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let j_end = self.emit(0);
                    self.emit_expr(rhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let end = self.words.len();
                    self.words[j_end] = enc_cbz(0, j_end, end);
                    return Ok(());
                }
                if *op == BinOp::Or {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let j_end = self.emit(0);
                    self.emit_expr(rhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let end = self.words.len();
                    self.words[j_end] = enc_cbnz(0, j_end, end);
                    return Ok(());
                }

                // IEEE-754 f64 hardware floating-point fast path!
                if self.expr_kind(lhs).is_float() || self.expr_kind(rhs).is_float() {
                    return self.emit_float_binop(*op, lhs, rhs);
                }

                let signed = self.expr_kind(lhs).is_signed() || self.expr_kind(rhs).is_signed();

                // -1. Peephole Hardware MADD / MSUB Multiply-Accumulate Fusion (1 instruction!):
                //     `(a * b) + c`, `c + (a * b)` -> `MADD X0, X_a, X_b, X_c`
                //     `c - (a * b)`                -> `MSUB X0, X_a, X_b, X_c`
                if *op == BinOp::Add {
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = lhs.as_ref()
                    {
                        if let (Some(ra), Some(rb), Some(rc)) = (
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                            self.reg_for_var(rhs),
                        ) {
                            self.emit(enc_madd(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = rhs.as_ref()
                    {
                        if let (Some(rc), Some(ra), Some(rb)) = (
                            self.reg_for_var(lhs),
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                        ) {
                            self.emit(enc_madd(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                } else if *op == BinOp::Sub {
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = rhs.as_ref()
                    {
                        if let (Some(rc), Some(ra), Some(rb)) = (
                            self.reg_for_var(lhs),
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                        ) {
                            self.emit(enc_msub(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                }

                // 0. Peephole immediate shift (`UBFM`/`SBFM`: 1 instruction for `x << k`, `x >> k`!)
                if let Some(sh) = Self::shift_imm_for_expr(rhs) {
                    if matches!(op, BinOp::Shl | BinOp::Shr) {
                        let src_reg = if let Some(rn) = self.reg_for_var(lhs) {
                            rn
                        } else {
                            self.emit_expr(lhs)?;
                            0
                        };
                        if *op == BinOp::Shl {
                            self.emit(enc_lsl_imm(0, src_reg, sh));
                        } else if signed {
                            self.emit(enc_asr_imm(0, src_reg, sh));
                        } else {
                            self.emit(enc_lsr_imm(0, src_reg, sh));
                        }
                        return Ok(());
                    }
                }

                // 1. Register-direct LHS + imm12 RHS
                if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(enc_add_imm(0, rn, imm));
                            return Ok(());
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(enc_sub_imm(0, rn, imm));
                            return Ok(());
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(enc_cmp_imm(rn, imm));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                // 2. Register-direct LHS + Register-direct RHS
                if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                    self.emit_binop_regs(*op, rn, rm, signed);
                    return Ok(());
                }

                // 3. Expr LHS + imm12 RHS
                if let Some(imm) = Self::imm12_for_expr(rhs) {
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_add_imm(0, 0, imm));
                            return Ok(());
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_sub_imm(0, 0, imm));
                            return Ok(());
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_cmp_imm(0, imm));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                // 4. Expr LHS + Register-direct RHS
                if let Some(rm) = self.reg_for_var(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit_binop_regs(*op, 0, rm, signed);
                    return Ok(());
                }

                // 5. General fallback: use free callee-saved pair register if available, else stack push/pop
                if let Some(treg) = self.cur_fn_free_temp_reg {
                    if !self.temp_reg_in_use {
                        self.emit_expr(lhs)?;
                        self.emit(enc_mov_reg(treg, 0));
                        self.temp_reg_in_use = true;
                        let rhs_res = self.emit_expr(rhs);
                        self.temp_reg_in_use = false;
                        rhs_res?;
                        self.emit_binop_regs(*op, treg, 0, signed);
                        return Ok(());
                    }
                }
                self.emit_expr(lhs)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                self.emit_expr(rhs)?;
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit_binop_regs(*op, 1, 0, signed);
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if receiver == "Console" && method == "print" => {
                // Direct macOS SVC #0x80 inline Console.print (ZERO printf, ZERO libc!)
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Expr::StrLit(s, _) = &a.expr {
                        self.emit_write_literal(s.as_bytes());
                    } else {
                        let k = self.expr_kind(&a.expr);
                        self.emit_expr(&a.expr)?;
                        match k {
                            ValKind::Float => {
                                self.needs_print_f64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_f64".to_string()));
                            }
                            ValKind::Signed => {
                                self.needs_print_i64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_i64".to_string()));
                            }
                            ValKind::Unsigned | ValKind::Bool => {
                                self.needs_print_u64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_u64".to_string()));
                            }
                        }
                    }
                }
                self.emit_write_literal(b"\n");
                self.emit_imm64(0);
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if self.jit_mode => self.emit_jit_runtime_method(receiver, method, args),
            Expr::Call { callee, args, .. } => {
                let Some(param_tys) = self.fn_param_types.get(callee).cloned() else {
                    return Err(format!(
                        "`--fast` backend cannot call unknown/builtin fn `{}` — use default `axiom build`",
                        callee
                    ));
                };
                if param_tys.len() != args.len() {
                    return Err(format!(
                        "`--fast` backend call arity mismatch for `{}` (expected {}, got {})",
                        callee,
                        param_tys.len(),
                        args.len()
                    ));
                }
                // Flatten aggregate arguments (structs -> k regs, payload enums -> 2 regs, scalars -> 1 reg)
                let mut widths = Vec::with_capacity(args.len());
                let mut total_regs = 0usize;
                for pty in &param_tys {
                    let w = if let Some(sn) = self.type_struct_name(pty) {
                        self.struct_defs[&sn].len()
                    } else if self.type_payload_enum_name(pty).is_some() {
                        2
                    } else {
                        1
                    };
                    widths.push(w);
                    total_regs += w;
                }
                if total_regs > 8 {
                    return Err(format!(
                        "`--fast` backend supports up to 8 flattened argument registers (call to `{}` needs {})",
                        callee, total_regs
                    ));
                }
                if args.len() == 1 && total_regs <= 4 {
                    self.emit_expr(&args[0].expr)?;
                } else if total_regs > 0 {
                    for (a, &w) in args.iter().zip(widths.iter()) {
                        self.emit_expr(&a.expr)?;
                        for ri in 0..w {
                            self.emit(0xf81f_0fe0 | (ri as u32)); // STR X_ri, [SP, #-16]!
                        }
                    }
                    for ri in (0..total_regs).rev() {
                        self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
                    }
                }
                let call_site = self.emit(0);
                self.call_patches.push((call_site, callee.clone()));
                Ok(())
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let is_agg = self.infer_expr_struct(expr).is_some()
                    || self.infer_expr_payload_enum(expr).is_some();
                // Branchless CSEL fast path for scalar if-expressions!
                if !is_agg && self.try_emit_branchless_csel(cond, then_blk, else_blk)? {
                    return Ok(());
                }
                let (j_else, fcond) = self.emit_branch_if_false(cond)?;
                self.emit_block_value(then_blk)?;
                let j_end = self.emit(0);
                let else_pos = self.words.len();
                self.patch_branch_false(j_else, fcond, else_pos);
                self.emit_block_value(else_blk)?;
                let end_pos = self.words.len();
                self.words[j_end] = enc_b(j_end, end_pos);
                Ok(())
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let scrut_payload_enum = self.infer_expr_payload_enum(scrutinee);
                let scrut_kind = self.expr_kind(scrutinee);
                let scrut_slot = self.alloc_slot(None, scrut_kind);
                let scrut_payload_slot = if scrut_payload_enum.is_some() {
                    Some(self.alloc_slot(None, ValKind::Unsigned))
                } else {
                    None
                };
                self.emit_expr(scrutinee)?;
                self.emit_store_slot(scrut_slot, 0);
                if let Some(pslot) = scrut_payload_slot {
                    self.emit_store_slot(pslot, 1);
                }

                let mut end_jumps = Vec::new();
                for arm in arms {
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            if let Some(ref g) = arm.guard {
                                let (j_next, fcond) = self.emit_branch_if_false(g)?;
                                self.emit_expr(&arm.body)?;
                                let j_end = self.emit(0);
                                end_jumps.push(j_end);
                                let next_pos = self.words.len();
                                self.patch_branch_false(j_next, fcond, next_pos);
                            } else {
                                self.emit_expr(&arm.body)?;
                                let j = self.emit(0);
                                end_jumps.push(j);
                                break;
                            }
                        }
                        Pattern::Bind(bname) => {
                            self.push_scope();
                            let bslot = self.alloc_slot(Some(bname), scrut_kind);
                            self.emit_load_slot(scrut_slot);
                            self.emit_store_slot(bslot, 0);
                            if let Some(ref g) = arm.guard {
                                let (j_next, fcond) = self.emit_branch_if_false(g)?;
                                self.emit_expr(&arm.body)?;
                                self.pop_scope();
                                let j_end = self.emit(0);
                                end_jumps.push(j_end);
                                let next_pos = self.words.len();
                                self.patch_branch_false(j_next, fcond, next_pos);
                            } else {
                                self.emit_expr(&arm.body)?;
                                self.pop_scope();
                                let j = self.emit(0);
                                end_jumps.push(j);
                                break;
                            }
                        }
                        Pattern::Int(v) => {
                            let j_next = self.emit_compare_slot_eq(scrut_slot, *v as u64);
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                        Pattern::Bool(b) => {
                            let j_next =
                                self.emit_compare_slot_eq(scrut_slot, if *b { 1 } else { 0 });
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            let tag = self
                                .variant_tags
                                .get(&(typestate.clone(), variant.clone()))
                                .copied()
                                .ok_or_else(|| {
                                    format!("unknown variant `{}::{}` in match", typestate, variant)
                                })?;
                            let pfield = self
                                .variant_payload_field
                                .get(&(typestate.clone(), variant.clone()))
                                .cloned()
                                .flatten();
                            let j_next = self.emit_compare_slot_eq(scrut_slot, tag as u64);
                            self.push_scope();
                            if let Some(bname) = bind {
                                if let (Some(pslot), Some((pfname, pk))) =
                                    (scrut_payload_slot, pfield)
                                {
                                    let bslot = self.alloc_slot(Some(bname), pk);
                                    self.emit_load_slot(pslot);
                                    self.emit_store_slot(bslot, 0);
                                    if let Some(top) = self.struct_scopes.last_mut() {
                                        top.insert(
                                            bname.clone(),
                                            (
                                                format!("{}::{}", typestate, variant),
                                                vec![(pfname, bslot, pk)],
                                            ),
                                        );
                                    }
                                } else {
                                    let bslot = self.alloc_slot(Some(bname), scrut_kind);
                                    self.emit_load_slot(scrut_slot);
                                    self.emit_store_slot(bslot, 0);
                                }
                            }
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            self.pop_scope();
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                    }
                }
                let end_pos = self.words.len();
                for j in end_jumps {
                    self.words[j] = enc_b(j, end_pos);
                }
                Ok(())
            }
            Expr::Comptime { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
                self.emit_expr(inner)
            }
            Expr::FormatStr { parts, span } if self.jit_mode => {
                let mut has_acc = false;
                for p in parts {
                    if has_acc {
                        self.emit(0xf81f_0fe0); // STR X0 (prev str ptr), [SP, #-16]!
                    }
                    match p {
                        FormatPart::Lit(s) => {
                            self.emit_expr(&Expr::StrLit(s.clone(), *span))?;
                        }
                        FormatPart::Expr(pe) => {
                            if self.is_str_expr(pe) {
                                self.emit_expr(pe)?;
                            } else {
                                match self.expr_kind(pe) {
                                    ValKind::Float => {
                                        self.emit_jit_c_call_f64_last("axiom_f64_to_str", &[], pe)?;
                                    }
                                    ValKind::Signed => {
                                        self.emit_jit_c_call("axiom_i64_to_str", &[pe])?;
                                    }
                                    ValKind::Bool => {
                                        self.emit_jit_c_call("axiom_bool_to_str", &[pe])?;
                                    }
                                    ValKind::Unsigned => {
                                        self.emit_jit_c_call("axiom_u64_to_str", &[pe])?;
                                    }
                                }
                            }
                        }
                    }
                    if has_acc {
                        self.emit(enc_mov_reg(1, 0)); // X1 = rhs chunk
                        self.emit(0xf841_07e0); // LDR X0, [SP], #16 (lhs acc)
                        let Some((addr, _)) =
                            crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_str_concat")
                        else {
                            return Err("missing axiom_str_concat in JIT".into());
                        };
                        self.emit_imm64_reg(16, addr);
                        self.emit(0xd63f_0200); // BLR X16
                    } else {
                        has_acc = true;
                    }
                }
                if !has_acc {
                    self.emit_expr(&Expr::StrLit(String::new(), *span))?;
                }
                Ok(())
            }
            other => Err(format!(
                "`--fast` direct ARM64 backend does not support expression `{:?}` — use default `axiom build`",
                std::mem::discriminant(other)
            )),
        }
    }
}
