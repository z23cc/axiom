//! Instruction lowering for ARM64 Full-SSA (`SsaInst` -> AArch64 machine words).

use super::*;
use crate::backend::integer::Fault;

impl Arm64Emitter {
    fn emit_fault(&mut self, fault: Fault) {
        let site = self.emit(0x9400_0000); // BL, to the cold code of `fault`
        self.call_patches.push((site, fault.label().into()));
    }

    pub(super) fn emit_full_ssa_inst(
        &mut self,
        inst: &SsaInst,
        layout: &FullSsaLayout,
    ) -> Result<(), String> {
        self.emit_full_ssa_inst_with_fp(inst, layout, None)
    }

    pub(super) fn emit_full_ssa_inst_with_fp(
        &mut self,
        inst: &SsaInst,
        layout: &FullSsaLayout,
        mut fp_state: Option<(&mut Vec<(ValueId, u32)>, &mut usize)>,
    ) -> Result<(), String> {
        match &inst.op {
            SsaOp::Param(_, _) | SsaOp::ParamPtr(_, _) | SsaOp::ConstUnit => {}
            SsaOp::ConstInt(v) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(*v as u64);
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstFloat(f) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(f.to_bits());
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstBool(b) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64(u64::from(*b));
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::ConstStr(s) => {
                if self.jit_mode {
                    let cs = std::ffi::CString::new(s.as_str())
                        .map_err(|_| "string literal contains interior NUL byte".to_string())?;
                    let ptr = cs.as_ptr() as usize as u64;
                    self.pinned_strings.push(cs);
                    let site = self.words.len();
                    for w in encode_imm64_fixed4(0, ptr) {
                        self.emit(w);
                    }
                    self.jit_str_patches.push((site, s.as_bytes().to_vec()));
                } else {
                    let mut raw = s.as_bytes().to_vec();
                    raw.push(0);
                    let site = self.emit(0);
                    self.emit(0);
                    self.str_patches.push((site, raw));
                    self.emit(enc_mov_reg(0, 1));
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::FnAddr(name) => {
                self.cur_fn_used_abs_addr = true;
                let site = self.emit(0);
                self.emit(0);
                self.fn_addr_patches.push((site, name.clone()));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Alloca(_) => {
                let aoff = layout.alloca_offs[&inst.id];
                self.emit_addr_fp_neg(0, aoff);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Load { ptr, ty } => {
                let w = self.type_expr_word_width(ty);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_fp_neg(0, aoff - k * 8);
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                } else {
                    self.emit_load_val_word(layout, *ptr, 0, 9);
                    for k in 0..w {
                        self.emit_ldr_base_word(0, 9, k);
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                }
            }
            SsaOp::Store { ptr, val } => {
                let w = layout.val_words.get(val).copied().unwrap_or(0);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_val_word(layout, *val, k, 0);
                        self.emit_store_fp_neg(0, aoff - k * 8);
                    }
                } else {
                    self.emit_load_val_word(layout, *ptr, 0, 9);
                    for k in 0..w {
                        self.emit_load_val_word(layout, *val, k, 0);
                        self.emit_str_base_word(0, 9, k);
                    }
                }
            }
            SsaOp::FieldAddr {
                ptr,
                struct_name,
                field_idx,
                ..
            } => {
                let off_words = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .map(|(_, _, off, _)| *off)
                    .ok_or_else(|| {
                        format!("`--fast` ARM64 unknown struct field {struct_name}[{field_idx}]")
                    })?;
                self.emit_load_val_word(layout, *ptr, 0, 0);
                let byte_off = (off_words * 8) as u64;
                if byte_off > 0 {
                    if byte_off < 4096 {
                        self.emit(enc_add_imm(0, 0, byte_off as u32));
                    } else {
                        self.emit_imm64_reg(1, byte_off);
                        self.emit(enc_add_reg(0, 0, 1));
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::StructInit { name, fields } => {
                let flayout = self
                    .layout
                    .struct_field_layouts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("`--fast` ARM64 unknown struct `{name}`"))?;
                for (fi, &fv) in fields.iter().enumerate() {
                    let (_, _, foff, fw) = flayout[fi];
                    for k in 0..fw {
                        self.emit_load_val_word(layout, fv, k, 0);
                        self.emit_store_val_word(layout, inst.id, foff + k, 0);
                    }
                }
            }
            SsaOp::FieldGet {
                base,
                struct_name,
                field_idx,
            } => {
                let (_, _, foff, fw) = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .cloned()
                    .ok_or_else(|| {
                        format!("`--fast` ARM64 unknown struct field {struct_name}[{field_idx}]")
                    })?;
                for k in 0..fw {
                    self.emit_load_val_word(layout, *base, foff + k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::VariantInit {
                typestate,
                variant_idx,
                fields,
            } => {
                let total_w = self.layout.enum_widths.get(typestate).copied().unwrap_or(1);
                self.emit_imm64(*variant_idx as u64);
                self.emit_store_val_word(layout, inst.id, 0, 0);
                let mut written = 1usize;
                for (field_idx, &pfv) in fields.iter().enumerate() {
                    let (offset, pw) =
                        self.layout
                            .variant_field(typestate, *variant_idx, field_idx)?;
                    for k in 0..pw {
                        self.emit_load_val_word(layout, pfv, k, 0);
                        self.emit_store_val_word(layout, inst.id, offset + k, 0);
                    }
                    written = offset + pw;
                }
                if written < total_w {
                    self.emit_imm64(0);
                    for k in written..total_w {
                        self.emit_store_val_word(layout, inst.id, k, 0);
                    }
                }
            }
            SsaOp::VariantTag { base, .. } => {
                self.emit_load_val_word(layout, *base, 0, 0);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::VariantField {
                base,
                typestate,
                variant_idx,
                field_idx,
                ..
            } => {
                let (offset, fw) =
                    self.layout
                        .variant_field(typestate, *variant_idx, *field_idx)?;
                for k in 0..fw {
                    self.emit_load_val_word(layout, *base, offset + k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::Copy(v) => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                for k in 0..w {
                    self.emit_load_val_word(layout, *v, k, 0);
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::IntToBool(v) => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit(enc_cmp_imm(0, 0));
                self.emit(enc_cset(0, COND_NE));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::ByteToBool(v) => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit(0x9240_1c00); // AND X0, X0, #0xff
                self.emit(enc_cmp_imm(0, 0));
                self.emit(enc_cset(0, COND_NE));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::BoxI64(v) => {
                self.emit_load_val_word(layout, *v, 0, 0);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::UnboxI64 { val: v, to_ty } => {
                self.emit_load_val_word(layout, *v, 0, 0);
                if *to_ty == TypeExpr::Str {
                    let j_nonnull = self.emit(0);
                    if self.jit_mode {
                        let cs = std::ffi::CString::new("").unwrap();
                        let ptr = cs.as_ptr() as usize as u64;
                        self.pinned_strings.push(cs);
                        let site = self.words.len();
                        for w in encode_imm64_fixed4(0, ptr) {
                            self.emit(w);
                        }
                        self.jit_str_patches.push((site, Vec::new()));
                    } else {
                        let site = self.emit(0);
                        self.emit(0);
                        self.str_patches.push((site, vec![0]));
                        self.emit(enc_mov_reg(0, 1));
                    }
                    let done = self.words.len();
                    self.words[j_nonnull] = enc_cbnz(0, j_nonnull, done);
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Coerce { val, to_ty } => {
                let src_ty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                let src_w = layout.val_words.get(val).copied().unwrap_or(1);
                let dst_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                if dst_w == 0 {
                    return Ok(());
                }
                match (&src_ty, to_ty) {
                    (SsaType::I64, TypeExpr::F64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(0x9e62_0000); // SCVTF D0, X0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::U64 | SsaType::Bool, TypeExpr::F64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(0x9e63_0000); // UCVTF D0, X0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::F64, TypeExpr::I64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x9e78_0000); // FCVTZS X0, D0
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (SsaType::F64, TypeExpr::U64) => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x9e79_0000); // FCVTZU X0, D0
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    (_, TypeExpr::Bool) if src_ty != SsaType::Bool => {
                        self.emit_load_val_word(layout, *val, 0, 0);
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_NE));
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                    }
                    _ => {
                        let copy_w = src_w.min(dst_w);
                        for k in 0..copy_w {
                            self.emit_load_val_word(layout, *val, k, 0);
                            self.emit_store_val_word(layout, inst.id, k, 0);
                        }
                        if dst_w > copy_w {
                            self.emit_imm64(0);
                            for k in copy_w..dst_w {
                                self.emit_store_val_word(layout, inst.id, k, 0);
                            }
                        }
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let vty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                self.emit_load_val_word(layout, *val, 0, 0);
                match op {
                    UnaryOp::Not => {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    }
                    UnaryOp::Neg if vty == SsaType::F64 => {
                        self.emit(enc_fmov_d_from_x(0, 0));
                        self.emit(0x1e61_4000); // FNEG D0, D0
                        self.emit(enc_fmov_x_from_d(0, 0));
                        self.ssa_f64_ops += 1;
                    }
                    UnaryOp::Neg => {
                        self.emit(enc_neg_reg(0, 0));
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let lty = layout.val_types.get(lhs).cloned().unwrap_or(SsaType::U64);
                let rty = layout.val_types.get(rhs).cloned().unwrap_or(SsaType::U64);
                if (lty == SsaType::Str || rty == SsaType::Str)
                    && matches!(op, BinOp::Eq | BinOp::Ne)
                {
                    if let Some((ref mut fc, _)) = fp_state {
                        fc.clear();
                    }
                    self.emit_arm64_c_runtime_call(
                        "axiom_str_eq",
                        &[*lhs, *rhs],
                        layout,
                        false,
                        None,
                    )?;
                    if *op == BinOp::Ne {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    } else {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_NE));
                    }
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                    return Ok(());
                }

                let is_fp = lty == SsaType::F64 || rty == SsaType::F64 || inst.ty == SsaType::F64;
                let signed = lty == SsaType::I64 || rty == SsaType::I64 || inst.ty == SsaType::I64;

                // Fast immediate & power-of-2 strength-reduction path for integer BinOps
                if !is_fp {
                    let lc = layout.const_ints.get(lhs).copied();
                    let rc = layout.const_ints.get(rhs).copied();
                    if crate::backend::integer::needs_check(*op, rc) {
                        self.emit_load_val_word(layout, *lhs, 0, 0);
                        self.emit_load_val_word(layout, *rhs, 0, 1);
                        crate::backend::codegen_ssa_arm64::checked_binop(
                            &mut self.words,
                            &mut self.call_patches,
                            *op,
                            signed,
                            [0, 0, 1],
                        );
                        self.emit_store_val_word(layout, inst.id, 0, 0);
                        return Ok(());
                    }
                    match (op, lc, rc) {
                        (BinOp::Add | BinOp::WrapAdd | BinOp::Sub | BinOp::WrapSub, _, Some(c))
                            if (0..4096).contains(&c) =>
                        {
                            let src = self.full_operand(layout, *lhs, 0);
                            let dst = self.reg_cache.pinned_reg(inst.id).unwrap_or(0);
                            let sub = matches!(op, BinOp::Sub | BinOp::WrapSub);
                            if c != 0 || dst != src {
                                self.emit(if sub {
                                    enc_sub_imm(dst, src, c as u32)
                                } else {
                                    enc_add_imm(dst, src, c as u32)
                                });
                            }
                            self.emit_store_val_word(layout, inst.id, 0, dst);
                            return Ok(());
                        }
                        (BinOp::Add | BinOp::WrapAdd, Some(c), _) if (0..4096).contains(&c) => {
                            let src = self.full_operand(layout, *rhs, 0);
                            let dst = self.reg_cache.pinned_reg(inst.id).unwrap_or(0);
                            if c != 0 || dst != src {
                                self.emit(enc_add_imm(dst, src, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, dst);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, _, Some(c))
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, Some(c), _)
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *rhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Div, _, Some(c))
                            if !signed && c > 0 && (c as u64).is_power_of_two() =>
                        {
                            let k = (c as u64).trailing_zeros();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if k > 0 {
                                self.emit(enc_lsr_imm_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Mod, _, Some(c))
                            if !signed && c > 0 && (c as u64).is_power_of_two() =>
                        {
                            let k = (c as u64).trailing_zeros();
                            if k == 0 {
                                self.emit_imm64(0);
                            } else {
                                self.emit_load_val_word(layout, *lhs, 0, 0);
                                self.emit(enc_and_lowmask_x(0, 0, k));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Shl, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c > 0 {
                                self.emit(enc_lsl_imm_x(0, 0, c as u32));
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::Shr, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            if c > 0 {
                                if signed {
                                    self.emit(enc_asr_imm_x(0, 0, c as u32));
                                } else {
                                    self.emit(enc_lsr_imm_x(0, 0, c as u32));
                                }
                            }
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (BinOp::BitAnd, _, Some(c))
                            if c > 0
                                && ((c as u64) & (c as u64).wrapping_add(1)) == 0
                                && (c as u64) < u64::MAX =>
                        {
                            let bits = (c as u64).count_ones();
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_and_lowmask_x(0, 0, bits));
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        (
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                            _,
                            Some(c),
                        ) if (0..4096).contains(&c) => {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_cmp_imm(0, c as u32));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            self.emit_store_val_word(layout, inst.id, 0, 0);
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                if is_fp {
                    if lty == SsaType::F64 {
                        let cached = fp_state
                            .as_ref()
                            .and_then(|(fc, _)| fc.iter().find(|(v, _)| v == lhs).map(|&(_, r)| r));
                        if let Some(dreg) = cached {
                            self.emit(enc_fmov_d_reg(0, dreg));
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word(layout, *lhs, 0, 0);
                            self.emit(enc_fmov_d_from_x(0, 0));
                        }
                    } else if lty == SsaType::I64 {
                        self.emit_load_val_word(layout, *lhs, 0, 0);
                        self.emit(0x9e62_0000); // SCVTF D0, X0
                    } else {
                        self.emit_load_val_word(layout, *lhs, 0, 0);
                        self.emit(0x9e63_0000); // UCVTF D0, X0
                    }
                    if rty == SsaType::F64 {
                        let cached = fp_state
                            .as_ref()
                            .and_then(|(fc, _)| fc.iter().find(|(v, _)| v == rhs).map(|&(_, r)| r));
                        if let Some(dreg) = cached {
                            self.emit(enc_fmov_d_reg(1, dreg));
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word(layout, *rhs, 0, 1);
                            self.emit(enc_fmov_d_from_x(1, 1));
                        }
                    } else if rty == SsaType::I64 {
                        self.emit_load_val_word(layout, *rhs, 0, 1);
                        self.emit(0x9e62_0021); // SCVTF D1, X1
                    } else {
                        self.emit_load_val_word(layout, *rhs, 0, 1);
                        self.emit(0x9e63_0021); // UCVTF D1, X1
                    }
                    self.ssa_f64_ops += 1;
                    let mut produced_f64 = false;
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(0x1e61_2800); // FADD D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(0x1e61_3800); // FSUB D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(0x1e61_0800); // FMUL D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Div => {
                            self.emit(0x1e61_1800); // FDIV D0, D0, D1
                            self.emit(enc_fmov_x_from_d(0, 0));
                            produced_f64 = true;
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(0x1e61_2000); // FCMP D0, D1
                            let cond = match op {
                                BinOp::Eq => COND_EQ,
                                BinOp::Ne => COND_NE,
                                BinOp::Lt => 4, // MI
                                BinOp::Le => COND_LS,
                                BinOp::Gt => COND_GT,
                                BinOp::Ge => COND_GE,
                                _ => unreachable!(),
                            };
                            self.emit(enc_cset(0, cond));
                        }
                        _ => {
                            return Err(format!(
                                "`--fast` ARM64 unsupported float binary op `{:?}`",
                                op
                            ));
                        }
                    }
                    if produced_f64 {
                        if let Some((fc, rr)) = fp_state {
                            let dreg = 16u32 + (*rr % 6) as u32;
                            *rr += 1;
                            self.emit(enc_fmov_d_reg(dreg, 0));
                            fc.retain(|&(v, r)| v != inst.id && r != dreg);
                            fc.push((inst.id, dreg));
                        }
                    }
                } else {
                    self.emit_load_val_word(layout, *lhs, 0, 0);
                    self.emit_load_val_word(layout, *rhs, 0, 1);
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(enc_add_reg(0, 0, 1));
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(enc_sub_reg(0, 0, 1));
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(enc_mul(0, 0, 1));
                        }
                        BinOp::Div => {
                            if signed {
                                self.emit(enc_sdiv(0, 0, 1));
                            } else {
                                self.emit(enc_udiv(0, 0, 1));
                            }
                        }
                        BinOp::Mod => {
                            if signed {
                                self.emit(enc_sdiv(2, 0, 1));
                            } else {
                                self.emit(enc_udiv(2, 0, 1));
                            }
                            self.emit(enc_msub(0, 2, 1, 0));
                        }
                        BinOp::BitAnd | BinOp::And => {
                            self.emit(enc_and_reg(0, 0, 1));
                        }
                        BinOp::BitOr | BinOp::Or => {
                            self.emit(enc_orr_reg(0, 0, 1));
                        }
                        BinOp::BitXor => {
                            self.emit(enc_eor_reg(0, 0, 1));
                        }
                        BinOp::Shl => {
                            self.emit(enc_lslv(0, 0, 1));
                        }
                        BinOp::Shr => {
                            if signed {
                                self.emit(enc_asrv(0, 0, 1));
                            } else {
                                self.emit(enc_lsrv(0, 0, 1));
                            }
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(enc_cmp_reg(0, 1));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                        }
                    }
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                self.emit_load_val_word(layout, *cond, 0, 2);
                self.emit(enc_cmp_imm(2, 0));
                for k in 0..w {
                    self.emit_load_val_word(layout, *then_val, k, 0);
                    self.emit_load_val_word(layout, *else_val, k, 1);
                    self.emit(enc_csel(0, 0, 1, COND_NE));
                    self.emit_store_val_word(layout, inst.id, k, 0);
                }
            }
            SsaOp::Crc32Byte { val } => {
                self.emit_load_val_word(layout, *val, 0, 0);
                self.emit(0x1adf_4000); // CRC32B W0, W0, WZR
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::Call { callee, args, .. } => {
                let ret_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                let mut total_arg_w = 0usize;
                for (mode, av) in args {
                    total_arg_w += if *mode == ParamMode::Mut {
                        1
                    } else {
                        layout.val_words.get(av).copied().unwrap_or(0)
                    };
                }
                let stack_bytes = if total_arg_w > 8 {
                    ((total_arg_w - 8) * 8).div_ceil(16) * 16
                } else {
                    0
                };
                if stack_bytes > 0 {
                    self.emit_sub_sp_imm(stack_bytes);
                    let mut flat = 0usize;
                    for (mode, av) in args {
                        let w = if *mode == ParamMode::Mut {
                            1
                        } else {
                            layout.val_words.get(av).copied().unwrap_or(0)
                        };
                        for k in 0..w {
                            if flat >= 8 {
                                self.emit_load_val_word(layout, *av, k, 0);
                                self.emit_str_sp_word(0, flat - 8);
                            }
                            flat += 1;
                        }
                    }
                }
                let mut reg_idx = 0usize;
                for (mode, av) in args {
                    let w = if *mode == ParamMode::Mut {
                        1
                    } else {
                        layout.val_words.get(av).copied().unwrap_or(0)
                    };
                    for k in 0..w {
                        if reg_idx < 8 {
                            self.emit_load_val_word(layout, *av, k, reg_idx as u32);
                        }
                        reg_idx += 1;
                    }
                }
                if ret_w > 4 {
                    let base = *layout
                        .val_offs
                        .get(&inst.id)
                        .ok_or_else(|| format!("missing frame slot for sret call `{callee}`"))?;
                    self.emit_addr_fp_neg(8, base); // X8 = &inst.id[0] (AAPCS64 sret)
                }
                let site = self.emit(0);
                self.call_patches.push((site, callee.clone()));
                if stack_bytes > 0 {
                    self.emit_add_sp_imm(stack_bytes);
                }
                if ret_w <= 4 {
                    for k in 0..ret_w {
                        self.emit_store_val_word(layout, inst.id, k, k as u32);
                    }
                } else if let Some(&base) = layout.val_offs.get(&inst.id) {
                    for k in 0..ret_w {
                        self.reg_cache.invalidate_off(base - k * 8);
                    }
                }
            }
            SsaOp::ExternCall {
                callee,
                args,
                ret_ty,
                c_signature,
            } => {
                c_signature.refuse_f32(callee)?;
                let expect_f64 = *ret_ty == TypeExpr::F64;
                let is_bool_ret = *ret_ty == TypeExpr::Bool;
                self.emit_arm64_c_runtime_call(
                    callee,
                    args,
                    layout,
                    is_bool_ret,
                    Some(expect_f64),
                )?;
                // C leaves the rest of the register undefined.
                let extend = match c_signature.ret {
                    CType::U8 => Some(enc_and_lowmask_x(0, 0, 8)),
                    CType::U16 => Some(enc_and_lowmask_x(0, 0, 16)),
                    CType::U32 => Some(enc_and_lowmask_x(0, 0, 32)),
                    CType::I32 => Some(0x9340_7c00), // SXTW X0, W0
                    CType::F32 | CType::Bool | CType::Word | CType::Aggregate => None,
                };
                if let Some(extend) = extend {
                    self.emit(extend);
                }
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args } => {
                if !self.jit_mode
                    && !self.obj_mode
                    && matches!(callee.as_str(), "axiom_arena_enter" | "axiom_arena_exit")
                {
                    return Ok(());
                }
                if callee == "axiom_strbuf_len" && args.len() == 1 {
                    self.emit_load_val_word(layout, args[0].1, 0, 9);
                    self.emit(0xd280_0000); // MOVZ X0, #0
                    let j_null = self.emit(0);
                    self.emit(0xf940_0520); // LDR X0, [X9, #8]
                    let done = self.words.len();
                    self.words[j_null] = enc_cbz(9, j_null, done);
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                    return Ok(());
                }
                if layout.inline_strbuf_pushes && callee == "axiom_strbuf_push_str"
                    && args.len() == 2
                    && (self.jit_mode || self.obj_mode)
                    // The copy ends at a NUL, and only a literal cannot have one inside.
                    && layout.const_strs.contains_key(&args[1].1)
                {
                    // Single-pass inline copy for short strings (<= 31 bytes) when cap - len >= 32!
                    self.emit_load_val_word(layout, args[0].1, 0, 9); // X9 = sb
                    self.emit_load_val_word(layout, args[1].1, 0, 10); // X10 = s
                    let j_null1 = self.emit(0);
                    let j_null2 = self.emit(0);
                    self.emit(0xf940_052b); // LDR X11, [X9, #8] (len)
                    self.emit(0xf940_092c); // LDR X12, [X9, #16] (cap)
                    self.emit(0xcb0b_018d); // SUB X13, X12, X11 (avail)
                    self.emit(0xf100_81bf); // CMP X13, #32
                    let j_slow1 = self.emit(0);
                    self.emit(0xf940_012e); // LDR X14, [X9, #0] (data)
                    self.emit(0xcb0e_014f); // SUB X15, X10, X14 (s - data)
                    self.emit(0xeb0c_01ff); // CMP X15, X12 ((uintptr_t)(s - data) < cap ?)
                    let j_slow2 = self.emit(0);
                    self.emit(enc_mov_reg(12, 14)); // X12 = data
                    self.emit(0x8b0b_018d); // ADD X13, X12, X11 (dst = data + len)
                    self.emit(enc_mov_reg(14, 10)); // X14 = src
                    self.emit(0xd280_03ef); // MOVZ X15, #31
                    let cpy_top = self.words.len();
                    self.emit(0x3840_15c0); // LDRB W0, [X14], #1
                    self.emit(0x3800_15a0); // STRB W0, [X13], #1
                    let j_fit = self.emit(0); // CBZ W0, .fit
                    self.emit(0xf100_05ef); // SUBS X15, X15, #1
                    let back = self.words.len();
                    self.emit(enc_b_cond(back, cpy_top, COND_NE));
                    let slow = self.words.len();
                    self.emit_arm64_c_runtime_call(
                        callee,
                        &[args[0].1, args[1].1],
                        layout,
                        false,
                        None,
                    )?;
                    let j_after_slow = self.emit(0);
                    let fit_pos = self.words.len();
                    self.emit(0xd100_05ad); // SUB X13, X13, #1 (exclude NUL)
                    self.emit(0xcb0c_01ab); // SUB X11, X13, X12 (new_len)
                    self.emit(0xf900_052b); // STR X11, [X9, #8]
                    let done = self.words.len();
                    self.words[j_null1] = enc_cbz(9, j_null1, done);
                    self.words[j_null2] = enc_cbz(10, j_null2, done);
                    self.words[j_slow1] = enc_b_cond(j_slow1, slow, COND_LO);
                    self.words[j_slow2] = enc_b_cond(j_slow2, slow, COND_LO);
                    let fit_off = ((fit_pos as isize - j_fit as isize) as i32 as u32) & 0x7ffff;
                    self.words[j_fit] = 0x3400_0000 | (fit_off << 5); // CBZ W0, .fit
                    self.words[j_after_slow] = enc_b(j_after_slow, done);
                    return Ok(());
                }
                if layout.inline_strbuf_pushes
                    && callee == "axiom_strbuf_push_u64"
                    && args.len() == 2
                    && (self.jit_mode || self.obj_mode)
                {
                    // Inline AArch64 base-10 formatting into stack scratch when cap - len >= 24!
                    self.emit_load_val_word(layout, args[0].1, 0, 9); // X9 = sb
                    self.emit_load_val_word(layout, args[1].1, 0, 10); // X10 = v
                    let j_null = self.emit(0);
                    self.emit(0xf940_052b); // LDR X11, [X9, #8] (len)
                    self.emit(0xf940_092c); // LDR X12, [X9, #16] (cap)
                    self.emit(0xcb0b_018d); // SUB X13, X12, X11
                    self.emit(0xf100_61bf); // CMP X13, #24
                    let j_slow = self.emit(0);
                    self.emit(0xd100_83ff); // SUB SP, SP, #32
                    self.emit(0x9100_63ec); // ADD X12, SP, #24 (pos)
                    self.emit(enc_mov_reg(13, 12)); // X13 = end = SP + 24
                    self.emit(0xd280_014e); // MOVZ X14, #10
                    let dig_top = self.words.len();
                    self.emit(0x9ace_094f); // UDIV X15, X10, X14 (q)
                    self.emit(0x9b0e_a9e0); // MSUB X0, X15, X14, X10 (r)
                    self.emit(0x9100_c000); // ADD X0, X0, #48
                    self.emit(0x381f_fd80); // STRB W0, [X12, #-1]!
                    self.emit(enc_mov_reg(10, 15)); // v = q
                    let back_dig = self.words.len();
                    let doff = ((dig_top as isize - back_dig as isize) as i32 as u32) & 0x7ffff;
                    self.emit(0xb500_0000 | (doff << 5) | 10); // CBNZ X10, .dig_top
                                                               // Copy [X12..X13) -> data + len
                    self.emit(0xf940_012e); // LDR X14, [X9, #0] (data)
                    self.emit(0x8b0b_01cf); // ADD X15, X14, X11 (dst)
                    let cp_top = self.words.len();
                    self.emit(0x3840_1580); // LDRB W0, [X12], #1
                    self.emit(0x3800_15e0); // STRB W0, [X15], #1
                    self.emit(0xeb0d_019f); // CMP X12, X13
                    let back_cp = self.words.len();
                    self.emit(enc_b_cond(back_cp, cp_top, COND_LO));
                    self.emit(0x3900_01ff); // STRB WZR, [X15]
                    self.emit(0xcb0e_01eb); // SUB X11, X15, X14 (new_len)
                    self.emit(0xf900_052b); // STR X11, [X9, #8]
                    self.emit(0x9100_83ff); // ADD SP, SP, #32
                    let j_done = self.emit(0);
                    let slow = self.words.len();
                    self.words[j_slow] = enc_b_cond(j_slow, slow, COND_LO);
                    self.emit_arm64_c_runtime_call(
                        callee,
                        &[args[0].1, args[1].1],
                        layout,
                        false,
                        None,
                    )?;
                    let done = self.words.len();
                    self.words[j_null] = enc_cbz(9, j_null, done);
                    self.words[j_done] = enc_b(j_done, done);
                    return Ok(());
                }
                if layout.inline_strbuf_pushes
                    && callee == "axiom_strbuf_push_byte"
                    && args.len() == 2
                    && (self.jit_mode || self.obj_mode)
                {
                    self.emit_load_val_word(layout, args[0].1, 0, 9);
                    self.emit_load_val_word(layout, args[1].1, 0, 10);
                    let j_null = self.emit(0);
                    self.emit(0xf940_052b); // LDR X11, [X9, #8] (len)
                    self.emit(0xf940_092c); // LDR X12, [X9, #16] (cap)
                    self.emit(0x9100_056d); // ADD X13, X11, #1
                    self.emit(0xeb0c_01bf); // CMP X13, X12
                    let j_slow = self.emit(0);
                    self.emit(0xf940_012c); // LDR X12, [X9, #0] (data)
                    self.emit(0x8b0b_018c); // ADD X12, X12, X11
                    self.emit(0x3900_018a); // STRB W10, [X12]
                    self.emit(0x3900_059f); // STRB WZR, [X12, #1]
                    self.emit(0xf900_052d); // STR X13, [X9, #8]
                    let j_done = self.emit(0);
                    let slow = self.words.len();
                    self.words[j_slow] = enc_b_cond(j_slow, slow, COND_HS);
                    self.emit_arm64_c_runtime_call(
                        callee,
                        &[args[0].1, args[1].1],
                        layout,
                        false,
                        None,
                    )?;
                    let done = self.words.len();
                    self.words[j_null] = enc_cbz(9, j_null, done);
                    self.words[j_done] = enc_b(j_done, done);
                    return Ok(());
                }
                let arg_ids: Vec<ValueId> = args.iter().map(|(_, v)| *v).collect();
                let is_i8_bool = inst.ty == SsaType::Bool;
                self.emit_arm64_c_runtime_call(callee, &arg_ids, layout, is_i8_bool, None)?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            }
            | SsaOp::VecSet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                let value = match &inst.op {
                    SsaOp::VecSet { val, .. } => Some(*val),
                    _ => None,
                };
                if *unchecked {
                    let base = layout.cached_vec_data(inst.id).unwrap_or_else(|| {
                        let handle = self.full_operand(layout, *vec_val, 9);
                        self.emit(0xf940_0009 | (handle << 5)); // LDR X9, [handle]
                        9
                    });
                    let index = self.full_operand(layout, *idx, 10);
                    if let Some(val) = value {
                        let src = self.full_operand(layout, val, 0);
                        self.emit(0xf820_7800 | (base << 5) | (index << 16) | src);
                    } else {
                        let dst = self.reg_cache.pinned_reg(inst.id).unwrap_or(0);
                        self.emit(0xf860_7800 | (base << 5) | (index << 16) | dst);
                        self.emit_store_val_word(layout, inst.id, 0, dst);
                    }
                    return Ok(());
                }
                self.emit_load_val_word(layout, *vec_val, 0, 9);
                self.emit_load_val_word(layout, *idx, 0, 10);
                if let Some(val) = value {
                    self.emit_load_val_word(layout, val, 0, 0);
                }
                let null = self.emit(0);
                self.emit(0xf940_052b); // LDR X11, [X9, #8] (len)
                self.emit(0xeb0b_015f); // CMP X10, X11
                let bounds = self.emit(0);
                let base = layout.init_vec_data(inst.id).unwrap_or(9);
                self.emit(0xf940_0120 | base); // LDR Xbase, [X9] (data)
                let access = if value.is_some() {
                    0xf82a_7800
                } else {
                    0xf86a_7800
                };
                self.emit(access | (base << 5)); // STR/LDR X0, [base, X10, LSL #3]
                let done = self.emit(0);
                let slow = self.words.len();
                self.words[null] = enc_cbz(9, null, slow);
                self.words[bounds] = enc_b_cond(bounds, slow, COND_HS);
                // Use the operands live at both guards. Reloading them here would
                // record register-cache entries the successful path never filled.
                let callee = if value.is_some() {
                    self.emit(enc_mov_reg(2, 0));
                    "axiom_vec_set"
                } else {
                    "axiom_vec_get"
                };
                if !self.jit_mode && !self.obj_mode {
                    return Err(format!(
                        "`--fast` standalone ARM64 cannot call runtime `{callee}` — use `--jit` or `axiom build`"
                    ));
                }
                self.emit(enc_mov_reg(0, 9));
                self.emit(enc_mov_reg(1, 10));
                self.emit_ext_rt_call(callee)?;
                self.words[done] = enc_b(done, self.words.len());
                if value.is_none() {
                    self.emit_store_val_word(layout, inst.id, 0, 0);
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                self.emit_load_val_word(layout, *vec_val, 0, 9);
                self.emit(0xf940_0520); // LDR X0, [X9, #8] (AxVec.len)
                if let Some(rd) = layout.init_vec_data(inst.id) {
                    self.emit(0xf940_0120 | rd);
                }
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push" && args.len() == 1 => {
                if !self.jit_mode && !self.obj_mode {
                    return Err(
                        "`--fast` standalone ARM64 cannot call runtime `axiom_vec_push` — use `--jit` or `axiom build`"
                            .into(),
                    );
                }
                // Inline 8-instruction fast path: if len < cap { data[len++] = val; } else { axiom_vec_push(h, val) }
                // Eliminates millions of C FFI calls when pushing into pre-allocated / growing `Vec`s & SoA columns.
                self.emit_load_val_word(layout, *rv, 0, 9); // X9  = AxVec* h
                self.emit_load_val_word(layout, args[0].1, 0, 10); // X10 = u64 val
                self.emit(0xf940_052b); // LDR X11, [X9, #8]  (len)
                self.emit(0xf940_092c); // LDR X12, [X9, #16] (cap)
                self.emit(enc_cmp_reg(11, 12)); // CMP X11, X12
                let j_slow = self.emit(0); // B.HS slow
                self.emit(0xf940_012d); // LDR X13, [X9]      (data)
                self.emit(0xf82b_79aa); // STR X10, [X13, X11, LSL #3]
                self.emit(0x9100_056b); // ADD X11, X11, #1
                self.emit(0xf900_052b); // STR X11, [X9, #8]  (len = len + 1)
                let j_done = self.emit(0); // B done
                let slow_pos = self.words.len();
                self.words[j_slow] = enc_b_cond(j_slow, slow_pos, COND_HS);
                self.emit(enc_mov_reg(0, 9)); // X0 = h
                self.emit(enc_mov_reg(1, 10)); // X1 = val
                self.emit_ext_rt_call("axiom_vec_push")?;
                let done_pos = self.words.len();
                self.words[j_done] = enc_b(j_done, done_pos);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "__set_len" && args.len() == 1 => {
                self.emit_load_val_word(layout, *rv, 0, 9);
                self.emit_load_val_word(layout, args[0].1, 0, 10);
                self.emit(0xf900_052a); // STR X10, [X9, #8]
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push_unchecked" && args.len() == 1 => {
                // Proven-capacity 5-instruction fast path (no cap check, no slow C call!)
                self.emit_load_val_word(layout, *rv, 0, 9); // X9  = AxVec* h
                self.emit_load_val_word(layout, args[0].1, 0, 10); // X10 = u64 val
                self.emit(0xf940_052b); // LDR X11, [X9, #8]  (len)
                self.emit(0xf940_012d); // LDR X13, [X9]      (data)
                self.emit(0xf82b_79aa); // STR X10, [X13, X11, LSL #3]
                self.emit(0x9100_056b); // ADD X11, X11, #1
                self.emit(0xf900_052b); // STR X11, [X9, #8]  (len = len + 1)
            }
            SsaOp::Print { args } if self.jit_mode || self.obj_mode => {
                for a in args {
                    let ty = layout.val_types.get(a).unwrap_or(&SsaType::U64);
                    self.emit_load_val_word(layout, *a, 0, 0);
                    if *ty == SsaType::F64 {
                        self.emit(enc_fmov_d_from_x(0, 0));
                    }
                    self.emit_ext_rt_call(crate::backend::console_part(ty))?;
                }
                self.emit_ext_rt_call("axiom_console_end")?;
            }
            // Without the runtime there is one thread, and no other output between the pieces.
            SsaOp::Print { args } => {
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Some(lit) = layout.const_strs.get(a) {
                        self.emit_write_literal(lit.as_bytes());
                    } else {
                        let ty = layout.val_types.get(a).cloned().unwrap_or(SsaType::U64);
                        if ty == SsaType::Str {
                            // Inline NUL-terminated strlen + macOS SVC #0x80 write
                            self.emit_load_val_word(layout, *a, 0, 1); // X1 = ptr
                            let j_null = self.emit(0);
                            self.emit(0xd280_0002); // MOVZ X2, #0 (len)
                            let sl_top = self.words.len();
                            self.emit(0x3862_6823); // LDRB W3, [X1, X2]
                            self.emit(0x3400_0063); // CBZ W3, +12 (skip ADD + B)
                            self.emit(0x9100_0442); // ADD X2, X2, #1
                            let back = self.words.len();
                            self.emit(enc_b(back, sl_top));
                            self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
                            self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
                            self.emit(0xd400_1001); // SVC #0x80
                            let done = self.words.len();
                            self.words[j_null] = enc_cbz(1, j_null, done);
                        } else if ty == SsaType::F64 {
                            return Err("printing f64 requires the linked ARM64 runtime".into());
                        } else if ty == SsaType::Bool {
                            self.emit_load_val_word(layout, *a, 0, 0);
                            let j_false = self.emit(0);
                            self.emit_write_literal(b"true");
                            let j_done = self.emit(0);
                            let false_pos = self.words.len();
                            self.emit_write_literal(b"false");
                            let done_pos = self.words.len();
                            self.words[j_false] = enc_cbz(0, j_false, false_pos);
                            self.words[j_done] = enc_b(j_done, done_pos);
                        } else {
                            self.emit_load_val_word(layout, *a, 0, 0);
                            let helper = match ty {
                                SsaType::I64 => {
                                    self.needs_print_i64 = true;
                                    "__axiom_print_i64"
                                }
                                _ => {
                                    self.needs_print_u64 = true;
                                    "__axiom_print_u64"
                                }
                            };
                            let site = self.emit(0);
                            self.call_patches.push((site, helper.to_string()));
                        }
                    }
                }
                self.emit_write_literal(b"\n");
            }
            SsaOp::Assert { cond, fault } => {
                self.emit_load_val_word(layout, *cond, 0, 0);
                self.emit(enc_cbnz(0, 0, 2));
                self.emit_fault(*fault);
            }
            SsaOp::Trap => self.emit_fault(Fault::Declared),
            SsaOp::CtxLoad { ctx_ptr, idx, .. } => {
                self.emit_load_val_word(layout, *ctx_ptr, 0, 9);
                self.emit(0xf940_0000 | (((*idx as u32) & 0xfff) << 10) | (9 << 5));
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::ParForCall {
                start,
                end,
                worker,
                captures,
            } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit_sub_sp_imm(cap_bytes);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word(layout, cv, 0, 0);
                        self.emit_str_base_word(0, 31, ci);
                    }
                }
                if self.jit_mode || self.obj_mode {
                    // True multi-core work-stealing dispatch: axiom_ws_parallel_for(start, end, worker_fn, ctx)
                    self.cur_fn_used_abs_addr = true;
                    let site = self.emit(0);
                    self.emit(0);
                    self.fn_addr_patches.push((site, worker.clone()));
                    self.emit(enc_mov_reg(2, 0)); // X2 = worker_fn
                    if cap_bytes > 0 {
                        self.emit(0x9100_03e3); // MOV X3, SP
                    } else {
                        self.emit_imm64_reg(3, 0);
                    }
                    self.emit_load_val_word(layout, *start, 0, 0); // X0 = start
                    self.emit_load_val_word(layout, *end, 0, 1); // X1 = end
                    self.emit_ext_rt_call("axiom_ws_parallel_for")?;
                } else {
                    if cap_bytes > 0 {
                        self.emit(0x9100_03e2); // MOV X2, SP
                    } else {
                        self.emit_imm64_reg(2, 0);
                    }
                    self.emit_load_val_word(layout, *start, 0, 0);
                    self.emit_load_val_word(layout, *end, 0, 1);
                    let site = self.emit(0);
                    self.call_patches.push((site, worker.clone()));
                }
                if cap_bytes > 0 {
                    self.emit_add_sp_imm(cap_bytes);
                }
            }
            SsaOp::ParallelCall { workers, captures } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit_sub_sp_imm(cap_bytes);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word(layout, cv, 0, 0);
                        self.emit_str_base_word(0, 31, ci);
                    }
                }
                if (self.jit_mode || self.obj_mode) && workers.len() > 1 {
                    let n = workers.len();
                    let arr_bytes = (n * 8).div_ceil(16) * 16;
                    self.emit_sub_sp_imm(2 * arr_bytes);
                    self.cur_fn_used_abs_addr = true;
                    if cap_bytes > 0 {
                        self.emit(0x9100_03e9); // MOV X9, SP
                        self.emit_imm64_reg(10, (2 * arr_bytes) as u64);
                        self.emit(0x8b0a_0129); // ADD X9, X9, X10 (cap_ptr)
                    } else {
                        self.emit_imm64_reg(9, 0);
                    }
                    let ctxs_word_base = arr_bytes / 8;
                    for (wi, w) in workers.iter().enumerate() {
                        let site = self.emit(0);
                        self.emit(0);
                        self.fn_addr_patches.push((site, w.clone())); // X0 = worker
                        self.emit_str_base_word(0, 31, wi);
                        self.emit_str_base_word(9, 31, ctxs_word_base + wi);
                    }
                    self.emit_imm64_reg(0, n as u64); // X0 = count
                    self.emit(0x9100_03e1); // MOV X1, SP (fns)
                    self.emit_imm64_reg(2, arr_bytes as u64);
                    self.emit(0x8b02_0022); // ADD X2, X1, X2 (ctxs)
                    self.emit_ext_rt_call("axiom_ws_parallel_tasks")?;
                    self.emit_add_sp_imm(2 * arr_bytes + cap_bytes);
                } else {
                    for w in workers {
                        if cap_bytes > 0 {
                            self.emit(0x9100_03e0); // MOV X0, SP
                        } else {
                            self.emit_imm64_reg(0, 0);
                        }
                        let site = self.emit(0);
                        self.call_patches.push((site, w.clone()));
                    }
                    if cap_bytes > 0 {
                        self.emit_add_sp_imm(cap_bytes);
                    }
                }
            }
            SsaOp::GlobalClockNow => {
                self.emit_arm64_c_runtime_call("axiom_clock_now", &[], layout, false, Some(false))?;
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::GlobalRandNext => {
                self.emit_arm64_c_runtime_call(
                    "axiom_rand_next_u64",
                    &[],
                    layout,
                    false,
                    Some(false),
                )?;
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::TableOp(op) => {
                use crate::backend::table::Word;
                let call = self.tables.plan(op)?;
                if !self.obj_mode && !self.jit_mode {
                    return Err("table operations require the linked runtime".into());
                }
                let bytes = call
                    .buffer
                    .as_ref()
                    .map_or(0, |words| words.len().div_ceil(2) * 16);
                self.emit_sub_sp_imm(bytes);
                if let Some(words) = call.buffer {
                    for (i, word) in words.into_iter().enumerate() {
                        match word {
                            Word::Imm(n) => self.emit_imm64(n),
                            Word::Val(v) => self.emit_load_val_word(layout, v, 0, 0),
                        }
                        self.emit_str_sp_word(0, i);
                    }
                    self.emit(enc_add_imm(call.args.len() as u32, 31, 0)); // MOV Xn, SP
                }
                for (i, word) in call.args.into_iter().enumerate() {
                    match word {
                        Word::Imm(n) => self.emit_imm64_reg(i as u32, n),
                        Word::Val(v) => self.emit_load_val_word(layout, v, 0, i as u32),
                    }
                }
                self.emit_ext_rt_call(call.symbol)?;
                self.emit_add_sp_imm(bytes);
                self.emit_store_val_word(layout, inst.id, 0, 0);
            }
            SsaOp::GlobalAuditRecord
            | SsaOp::MethodCall { .. }
            | SsaOp::LoadVar(_)
            | SsaOp::StoreVar(_, _) => {
                return Err(format!(
                    "`--fast` ARM64 backend does not support SSA op `{:?}` — use `axiom build`",
                    inst.op
                ));
            }
        }
        Ok(())
    }
}
