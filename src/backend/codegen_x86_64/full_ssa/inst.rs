//! Instruction lowering for x86_64 Full-SSA (`SsaInst` -> AMD64/SSE2 machine bytes).

use super::*;
use crate::backend::integer::Fault;

impl X86Emitter {
    /// The rel32 of a jump to the cold code of `fault`.
    fn emit_fault_target(&mut self, fault: Fault) {
        self.call_patches
            .push((self.code.len(), fault.label().into()));
        self.emit_i32(0);
    }

    pub(super) fn emit_full_ssa_inst(
        &mut self,
        inst: &SsaInst,
        layout: &X86FullSsaLayout,
    ) -> Result<(), String> {
        self.emit_full_ssa_inst_with_fp(inst, layout, None)
    }

    pub(super) fn emit_full_ssa_inst_with_fp(
        &mut self,
        inst: &SsaInst,
        layout: &X86FullSsaLayout,
        mut fp_state: Option<(&mut Vec<(ValueId, u8)>, &mut usize)>,
    ) -> Result<(), String> {
        match &inst.op {
            SsaOp::Param(_, _) | SsaOp::ParamPtr(_, _) | SsaOp::ConstUnit => {}
            SsaOp::ConstInt(v) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(*v as u64);
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstFloat(f) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(f.to_bits());
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstBool(b) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(u64::from(*b));
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstStr(s) => {
                if self.jit_mode {
                    let cs = std::ffi::CString::new(s.as_str())
                        .map_err(|_| "string literal contains interior NUL byte".to_string())?;
                    let ptr = cs.as_ptr() as usize as u64;
                    self.pinned_strings.push(cs);
                    self.emit(&[0x48, 0xb8]); // MOV RAX, imm64
                    let site = self.code.len();
                    self.emit_u64(ptr);
                    self.jit_str_patches.push((site, s.as_bytes().to_vec()));
                } else {
                    let mut raw = s.as_bytes().to_vec();
                    raw.push(0);
                    self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                    let p = self.code.len();
                    self.emit_i32(0);
                    self.str_patches.push((p, raw));
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::FnAddr(name) => {
                self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                let rel_pos = self.code.len();
                self.emit_i32(0);
                self.fn_addr_patches.push((rel_pos, name.clone()));
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Alloca(_) => {
                let aoff = layout.alloca_offs[&inst.id];
                self.emit(&[0x48, 0x8d, 0x85]); // LEA RAX, [RBP - aoff]
                self.emit_i32(-(aoff as i32));
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Load { ptr, ty } => {
                let w = self.type_expr_word_width(ty);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_rbp_neg_rax(aoff - k * 8);
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                } else {
                    self.emit_load_val_word_r11(layout, *ptr, 0);
                    for k in 0..w {
                        self.emit(&[0x49, 0x8b, 0x83]); // MOV RAX, [R11 + k*8]
                        self.emit_i32((k * 8) as i32);
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                }
            }
            SsaOp::Store { ptr, val } => {
                let w = layout.val_words.get(val).copied().unwrap_or(0);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_val_word_rax(layout, *val, k);
                        self.emit_store_rbp_neg_rax(aoff - k * 8);
                    }
                } else {
                    self.emit_load_val_word_r11(layout, *ptr, 0);
                    for k in 0..w {
                        self.emit_load_val_word_rax(layout, *val, k);
                        self.emit(&[0x49, 0x89, 0x83]); // MOV [R11 + k*8], RAX
                        self.emit_i32((k * 8) as i32);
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
                        format!("`x86_64-fast` unknown struct field {struct_name}[{field_idx}]")
                    })?;
                self.emit_load_val_word_rax(layout, *ptr, 0);
                let byte_off = (off_words * 8) as i32;
                if byte_off > 0 {
                    self.emit(&[0x48, 0x05]); // ADD RAX, imm32
                    self.emit_i32(byte_off);
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::StructInit { name, fields } => {
                let flayout = self
                    .layout
                    .struct_field_layouts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("`x86_64-fast` unknown struct `{name}`"))?;
                for (fi, &fv) in fields.iter().enumerate() {
                    let (_, _, foff, fw) = flayout[fi];
                    for k in 0..fw {
                        self.emit_load_val_word_rax(layout, fv, k);
                        self.emit_store_val_word_rax(layout, inst.id, foff + k);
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
                        format!("`x86_64-fast` unknown struct field {struct_name}[{field_idx}]")
                    })?;
                for k in 0..fw {
                    self.emit_load_val_word_rax(layout, *base, foff + k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::VariantInit {
                typestate,
                variant_idx,
                fields,
            } => {
                let total_w = self.layout.enum_widths.get(typestate).copied().unwrap_or(1);
                self.emit_imm64_rax(*variant_idx as u64);
                self.emit_store_val_word_rax(layout, inst.id, 0);
                let mut written = 1usize;
                for (field_idx, &pfv) in fields.iter().enumerate() {
                    let (offset, pw) =
                        self.layout
                            .variant_field(typestate, *variant_idx, field_idx)?;
                    for k in 0..pw {
                        self.emit_load_val_word_rax(layout, pfv, k);
                        self.emit_store_val_word_rax(layout, inst.id, offset + k);
                    }
                    written = offset + pw;
                }
                if written < total_w {
                    self.emit_imm64_rax(0);
                    for k in written..total_w {
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                }
            }
            SsaOp::VariantTag { base, .. } => {
                self.emit_load_val_word_rax(layout, *base, 0);
                self.emit_store_val_word_rax(layout, inst.id, 0);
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
                    self.emit_load_val_word_rax(layout, *base, offset + k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::Copy(v) => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                for k in 0..w {
                    self.emit_load_val_word_rax(layout, *v, k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::IntToBool(v) => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::ByteToBool(v) => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit(&[0x84, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::BoxI64(v) => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::UnboxI64 { val: v, to_ty } => {
                self.emit_load_val_word_rax(layout, *v, 0);
                if *to_ty == TypeExpr::Str {
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x85]); // TEST RAX, RAX; JNZ .done
                    let j_nonnull = self.code.len();
                    self.emit_i32(0);
                    if self.jit_mode {
                        let cs = std::ffi::CString::new("").unwrap();
                        let ptr = cs.as_ptr() as usize as u64;
                        self.pinned_strings.push(cs);
                        self.emit(&[0x48, 0xb8]); // MOV RAX, imm64
                        let site = self.code.len();
                        self.emit_u64(ptr);
                        self.jit_str_patches.push((site, Vec::new()));
                    } else {
                        self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                        let p = self.code.len();
                        self.emit_i32(0);
                        self.str_patches.push((p, vec![0]));
                    }
                    let done = self.code.len();
                    self.patch_rel32(j_nonnull, done);
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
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
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // CVTSI2SD XMM0, RAX
                        self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::U64 | SsaType::Bool, TypeExpr::F64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit_u64_rax_to_xmm0();
                        self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::F64, TypeExpr::I64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0]); // CVTTSD2SI RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::F64, TypeExpr::U64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                        self.emit_xmm0_to_u64_rax();
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (_, TypeExpr::Bool) if src_ty != SsaType::Bool => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    _ => {
                        let copy_w = src_w.min(dst_w);
                        for k in 0..copy_w {
                            self.emit_load_val_word_rax(layout, *val, k);
                            self.emit_store_val_word_rax(layout, inst.id, k);
                        }
                        if dst_w > copy_w {
                            self.emit_imm64_rax(0);
                            for k in copy_w..dst_w {
                                self.emit_store_val_word_rax(layout, inst.id, k);
                            }
                        }
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let vty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                self.emit_load_val_word_rax(layout, *val, 0);
                match op {
                    UnaryOp::Not => {
                        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    }
                    UnaryOp::Neg if vty == SsaType::F64 => {
                        self.emit(&[0x48, 0xb9]); // MOV RCX, 0x8000_0000_0000_0000
                        self.emit_u64(0x8000_0000_0000_0000);
                        self.emit(&[0x48, 0x31, 0xc8]); // XOR RAX, RCX
                        self.ssa_f64_ops += 1;
                    }
                    UnaryOp::Neg => {
                        self.emit(&[0x48, 0xf7, 0xd8]); // NEG RAX
                    }
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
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
                    self.emit_x86_c_runtime_call(
                        "axiom_str_eq",
                        &[*lhs, *rhs],
                        layout,
                        false,
                        None,
                    )?;
                    let setcc = if *op == BinOp::Ne { 0x94 } else { 0x95 };
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, setcc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                    return Ok(());
                }

                let is_fp = lty == SsaType::F64 || rty == SsaType::F64 || inst.ty == SsaType::F64;
                let signed = lty == SsaType::I64 || rty == SsaType::I64 || inst.ty == SsaType::I64;

                // Fast immediate & power-of-2 strength-reduction path for integer BinOps
                if !is_fp {
                    let lc = layout.const_ints.get(lhs).copied();
                    let rc = layout.const_ints.get(rhs).copied();
                    if crate::backend::integer::needs_check(*op, rc)
                        || (signed
                            && matches!(op, BinOp::Div | BinOp::Mod)
                            && rc.is_none_or(|c| c as i64 == -1))
                    {
                        self.emit_load_val_word_rax(layout, *lhs, 0);
                        self.emit_load_val_word_rcx(layout, *rhs, 0);
                        crate::backend::codegen_ssa_x86_64::checked_binop(
                            &mut self.code,
                            &mut self.call_patches,
                            *op,
                            signed,
                        );
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                        return Ok(());
                    }
                    match (op, lc, rc) {
                        (BinOp::Add | BinOp::WrapAdd, _, Some(c)) if i32::try_from(c).is_ok() => {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if c != 0 {
                                self.emit_add_rax_imm32(c as i32);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Add | BinOp::WrapAdd, Some(c), _) if i32::try_from(c).is_ok() => {
                            self.emit_load_val_word_rax(layout, *rhs, 0);
                            if c != 0 {
                                self.emit_add_rax_imm32(c as i32);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Sub | BinOp::WrapSub, _, Some(c)) if i32::try_from(c).is_ok() => {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if c != 0 {
                                self.emit_sub_rax_imm32(c as i32);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, _, Some(c))
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros() as u8;
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if k > 0 {
                                self.emit(&[0x48, 0xc1, 0xe0, k]); // SHL RAX, k
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Mul | BinOp::WrapMul, Some(c), _)
                            if c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 62) =>
                        {
                            let k = (c as u64).trailing_zeros() as u8;
                            self.emit_load_val_word_rax(layout, *rhs, 0);
                            if k > 0 {
                                self.emit(&[0x48, 0xc1, 0xe0, k]); // SHL RAX, k
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Div, _, Some(c))
                            if !signed && c > 0 && (c as u64).is_power_of_two() =>
                        {
                            let k = (c as u64).trailing_zeros() as u8;
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if k > 0 {
                                self.emit(&[0x48, 0xc1, 0xe8, k]); // SHR RAX, k
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Mod, _, Some(c))
                            if !signed
                                && c > 0
                                && (c as u64).is_power_of_two()
                                && (c as u64) <= (1u64 << 31) =>
                        {
                            let mask = (c as u64) - 1;
                            if mask == 0 {
                                self.emit(&[0x31, 0xc0]); // XOR EAX, EAX
                            } else {
                                self.emit_load_val_word_rax(layout, *lhs, 0);
                                if mask <= 127 {
                                    self.emit(&[0x48, 0x83, 0xe0, mask as u8]); // AND RAX, imm8
                                } else {
                                    self.emit(&[0x48, 0x25]); // AND RAX, imm32
                                    self.emit_i32(mask as i32);
                                }
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Shl, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if c > 0 {
                                self.emit(&[0x48, 0xc1, 0xe0, c as u8]); // SHL RAX, c
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::Shr, _, Some(c)) if (0..64).contains(&c) => {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if c > 0 {
                                let ext = if signed { 0xf8 } else { 0xe8 };
                                self.emit(&[0x48, 0xc1, ext, c as u8]); // SAR/SHR RAX, c
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::BitAnd, _, Some(c)) if i32::try_from(c).is_ok() => {
                            let imm = c as i32;
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if (-128..=127).contains(&imm) {
                                self.emit(&[0x48, 0x83, 0xe0, imm as i8 as u8]);
                            } else {
                                self.emit(&[0x48, 0x25]);
                                self.emit_i32(imm);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::BitOr, _, Some(c)) if i32::try_from(c).is_ok() => {
                            let imm = c as i32;
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if (-128..=127).contains(&imm) {
                                self.emit(&[0x48, 0x83, 0xc8, imm as i8 as u8]);
                            } else {
                                self.emit(&[0x48, 0x0d]);
                                self.emit_i32(imm);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (BinOp::BitXor, _, Some(c)) if i32::try_from(c).is_ok() => {
                            let imm = c as i32;
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            if (-128..=127).contains(&imm) {
                                self.emit(&[0x48, 0x83, 0xf0, imm as i8 as u8]);
                            } else {
                                self.emit(&[0x48, 0x35]);
                                self.emit_i32(imm);
                            }
                            self.emit_store_val_word_rax(layout, inst.id, 0);
                            return Ok(());
                        }
                        (
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                            _,
                            Some(c),
                        ) if i32::try_from(c).is_ok() => {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            self.emit_cmp_rax_imm32(c as i32);
                            let cc = x86_jcc_true(*op, signed) + 0x10; // Jcc 0x8x -> SETcc 0x9x
                            self.emit(&[0x0f, cc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                            self.emit_store_val_word_rax(layout, inst.id, 0);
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
                        if let Some(xreg) = cached {
                            self.emit(&[0xf2, 0x41, 0x0f, 0x10, 0xc0 | (xreg - 8)]);
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word_rax(layout, *lhs, 0);
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                        }
                    } else if lty == SsaType::I64 {
                        self.emit_load_val_word_rax(layout, *lhs, 0);
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // CVTSI2SD XMM0, RAX
                    } else {
                        self.emit_load_val_word_rax(layout, *lhs, 0);
                        self.emit_u64_rax_to_xmm0();
                    }
                    if rty == SsaType::F64 {
                        let cached = fp_state
                            .as_ref()
                            .and_then(|(fc, _)| fc.iter().find(|(v, _)| v == rhs).map(|&(_, r)| r));
                        if let Some(xreg) = cached {
                            self.emit(&[0xf2, 0x41, 0x0f, 0x10, 0xc8 | (xreg - 8)]);
                            self.reg_cache.hits += 1;
                        } else {
                            self.emit_load_val_word_rcx(layout, *rhs, 0);
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]); // MOVQ XMM1, RCX
                        }
                    } else if rty == SsaType::I64 {
                        self.emit_load_val_word_rcx(layout, *rhs, 0);
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc9]); // CVTSI2SD XMM1, RCX
                    } else {
                        self.emit_load_val_word_rcx(layout, *rhs, 0);
                        self.emit_u64_rcx_to_xmm1();
                    }
                    self.ssa_f64_ops += 1;
                    let mut produced_f64 = false;
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(&[0xf2, 0x0f, 0x58, 0xc1]); // ADDSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                            produced_f64 = true;
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]); // SUBSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                            produced_f64 = true;
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(&[0xf2, 0x0f, 0x59, 0xc1]); // MULSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                            produced_f64 = true;
                        }
                        BinOp::Div => {
                            self.emit(&[0xf2, 0x0f, 0x5e, 0xc1]); // DIVSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                            produced_f64 = true;
                        }
                        BinOp::Eq => {
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, 0x94, 0xc0, // SETE AL
                                0x0f, 0x9b, 0xc2, // SETNP DL
                                0x20, 0xd0, // AND AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Ne => {
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, 0x95, 0xc0, // SETNE AL
                                0x0f, 0x9a, 0xc2, // SETP DL
                                0x08, 0xd0, // OR AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Lt | BinOp::Le => {
                            let cc = if *op == BinOp::Lt { 0x92 } else { 0x96 };
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, cc, 0xc0, // SETB / SETBE AL
                                0x0f, 0x9b, 0xc2, // SETNP DL
                                0x20, 0xd0, // AND AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Gt | BinOp::Ge => {
                            let cc = if *op == BinOp::Gt { 0x97 } else { 0x93 };
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, 0x0f, cc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0,
                            ]);
                        }
                        _ => {
                            return Err(format!(
                                "`x86_64-fast` unsupported float binary op `{:?}`",
                                op
                            ));
                        }
                    }
                    if produced_f64 {
                        if let Some((fc, rr)) = fp_state {
                            let xreg = 8u8 + (*rr % 6) as u8;
                            *rr += 1;
                            self.emit(&[0xf2, 0x44, 0x0f, 0x10, 0xc0 | ((xreg - 8) << 3)]);
                            fc.retain(|&(v, r)| v != inst.id && r != xreg);
                            fc.push((inst.id, xreg));
                        }
                    }
                } else {
                    self.emit_load_val_word_rax(layout, *lhs, 0);
                    self.emit_load_val_word_rcx(layout, *rhs, 0);
                    match op {
                        BinOp::Add | BinOp::WrapAdd => self.emit(&[0x48, 0x01, 0xc8]),
                        BinOp::Sub | BinOp::WrapSub => self.emit(&[0x48, 0x29, 0xc8]),
                        BinOp::Mul | BinOp::WrapMul => self.emit(&[0x48, 0x0f, 0xaf, 0xc1]),
                        BinOp::Div => {
                            if signed {
                                self.emit(&[0x48, 0x99, 0x48, 0xf7, 0xf9]);
                            } else {
                                self.emit(&[0x31, 0xd2, 0x48, 0xf7, 0xf1]);
                            }
                        }
                        BinOp::Mod => {
                            if signed {
                                self.emit(&[0x48, 0x99, 0x48, 0xf7, 0xf9, 0x48, 0x89, 0xd0]);
                            } else {
                                self.emit(&[0x31, 0xd2, 0x48, 0xf7, 0xf1, 0x48, 0x89, 0xd0]);
                            }
                        }
                        BinOp::BitAnd | BinOp::And => self.emit(&[0x48, 0x21, 0xc8]),
                        BinOp::BitOr | BinOp::Or => self.emit(&[0x48, 0x09, 0xc8]),
                        BinOp::BitXor => self.emit(&[0x48, 0x31, 0xc8]),
                        BinOp::Shl => self.emit(&[0x48, 0xd3, 0xe0]),
                        BinOp::Shr => {
                            if signed {
                                self.emit(&[0x48, 0xd3, 0xf8]); // SAR
                            } else {
                                self.emit(&[0x48, 0xd3, 0xe8]); // SHR
                            }
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(&[0x48, 0x39, 0xc8]); // CMP RAX, RCX
                            let cc = match (op, signed) {
                                (BinOp::Eq, _) => 0x94,
                                (BinOp::Ne, _) => 0x95,
                                (BinOp::Lt, true) => 0x9c,
                                (BinOp::Le, true) => 0x9e,
                                (BinOp::Gt, true) => 0x9f,
                                (BinOp::Ge, true) => 0x9d,
                                (BinOp::Lt, false) => 0x92,
                                (BinOp::Le, false) => 0x96,
                                (BinOp::Gt, false) => 0x97,
                                (BinOp::Ge, false) => 0x93,
                                _ => unreachable!(),
                            };
                            self.emit(&[0x0f, cc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                        }
                    }
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                self.emit_load_val_word_r11(layout, *cond, 0);
                for k in 0..w {
                    self.emit_load_val_word_rax(layout, *else_val, k);
                    self.emit_load_val_word_rcx(layout, *then_val, k);
                    self.emit(&[0x4d, 0x85, 0xdb]); // TEST R11, R11
                    self.emit(&[0x48, 0x0f, 0x45, 0xc1]); // CMOVNE RAX, RCX
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::Crc32Byte { val } => {
                // Software IEEE 802.3 8-step CRC32 fallback (works on all baseline x86_64 CPUs)
                self.emit_load_val_word_rax(layout, *val, 0);
                self.emit(&[0x89, 0xc0]); // MOV EAX, EAX (zero-extend 32-bit)
                self.emit(&[0xb9, 0x08, 0x00, 0x00, 0x00]); // MOV ECX, 8
                self.emit(&[0xba, 0x20, 0x83, 0xb8, 0xed]); // MOV EDX, 0xEDB88320
                let top = self.code.len();
                self.emit(&[0xd1, 0xe8]); // SHR EAX, 1
                self.emit(&[0x73, 0x02]); // JNC +2
                self.emit(&[0x31, 0xd0]); // XOR EAX, EDX
                self.emit(&[0xff, 0xc9]); // DEC ECX
                self.emit(&[0x0f, 0x85]); // JNZ top
                let p = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(p, top);
                self.emit_store_val_word_rax(layout, inst.id, 0);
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
                let stack_bytes = if total_arg_w > 6 {
                    ((total_arg_w - 6) * 8).div_ceil(16) * 16
                } else {
                    0
                };
                if stack_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xec]); // SUB RSP, imm32
                    self.emit_u32(stack_bytes as u32);
                    let mut flat = 0usize;
                    for (mode, av) in args {
                        let w = if *mode == ParamMode::Mut {
                            1
                        } else {
                            layout.val_words.get(av).copied().unwrap_or(0)
                        };
                        for k in 0..w {
                            if flat >= 6 {
                                self.emit_load_val_word_rax(layout, *av, k);
                                self.emit_store_rsp_word_rax(flat - 6);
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
                        if reg_idx < 6 {
                            self.emit_load_val_word_argreg(layout, *av, k, reg_idx);
                        }
                        reg_idx += 1;
                    }
                }
                if ret_w > 4 {
                    let base = *layout
                        .val_offs
                        .get(&inst.id)
                        .ok_or_else(|| format!("missing frame slot for sret call `{callee}`"))?;
                    self.emit_lea_rbp_neg_r10(base); // R10 = &inst.id[0] (hidden sret)
                }
                self.emit(&[0xe8]);
                let p = self.code.len();
                self.emit_i32(0);
                self.call_patches.push((p, callee.clone()));
                if stack_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xc4]); // ADD RSP, imm32
                    self.emit_u32(stack_bytes as u32);
                }
                if ret_w == 1 {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                } else if ret_w > 1 && ret_w <= 4 {
                    if let Some(&base) = layout.val_offs.get(&inst.id) {
                        for k in 0..ret_w {
                            self.emit_store_rbp_neg_retreg(base - k * 8, k);
                        }
                    }
                } else if ret_w > 4 {
                    if let Some(&base) = layout.val_offs.get(&inst.id) {
                        for k in 0..ret_w {
                            self.reg_cache.invalidate_off(base - k * 8);
                        }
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
                self.emit_x86_c_runtime_call(callee, args, layout, is_bool_ret, Some(expect_f64))?;
                // C leaves the rest of the register undefined.
                match c_signature.ret {
                    CType::U8 => self.emit(&[0x0f, 0xb6, 0xc0]), // MOVZX EAX, AL
                    CType::U16 => self.emit(&[0x0f, 0xb7, 0xc0]), // MOVZX EAX, AX
                    CType::U32 => self.emit(&[0x89, 0xc0]),      // MOV EAX, EAX
                    CType::I32 => self.emit(&[0x48, 0x98]),      // CDQE
                    CType::F32 | CType::Bool | CType::Word | CType::Aggregate => {}
                }
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args } => {
                if !self.jit_mode
                    && !self.obj_mode
                    && matches!(callee.as_str(), "axiom_arena_enter" | "axiom_arena_exit")
                {
                    return Ok(());
                }
                let arg_ids: Vec<ValueId> = args.iter().map(|(_, v)| *v).collect();
                let is_i8_bool = inst.ty == SsaType::Bool;
                self.emit_x86_c_runtime_call(callee, &arg_ids, layout, is_i8_bool, None)?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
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
                self.emit_load_val_word_r11(layout, *vec_val, 0);
                self.emit_load_val_word_rcx(layout, *idx, 0);
                let guard = (!*unchecked).then(|| {
                    self.emit(&[0x4d, 0x85, 0xdb, 0x0f, 0x84]); // TEST R11, R11 / JZ
                    let null = self.code.len();
                    self.emit_i32(0);
                    self.emit(&[0x49, 0x3b, 0x4b, 0x08, 0x0f, 0x83]); // CMP RCX, [R11 + 8] / JAE
                    let bounds = self.code.len();
                    self.emit_i32(0);
                    (null, bounds)
                });
                if let Some(val) = value {
                    self.emit_load_val_word_rax(layout, val, 0);
                }
                self.emit(&[0x4d, 0x8b, 0x1b]); // MOV R11, [R11] (data)
                let op = if value.is_some() { 0x89 } else { 0x8b };
                self.emit(&[0x49, op, 0x04, 0xcb]); // MOV between RAX and [R11 + RCX*8]
                if let Some((null, bounds)) = guard {
                    let done = self.emit_jmp_placeholder();
                    let slow = self.code.len();
                    self.patch_rel32(null, slow);
                    self.patch_rel32(bounds, slow);
                    // Keep the runtime's index and length diagnostics on failure.
                    if let Some(val) = value {
                        self.emit_x86_c_runtime_call(
                            "axiom_vec_set",
                            &[*vec_val, *idx, val],
                            layout,
                            false,
                            None,
                        )?;
                    } else {
                        self.emit_x86_c_runtime_call(
                            "axiom_vec_get",
                            &[*vec_val, *idx],
                            layout,
                            false,
                            None,
                        )?;
                    }
                    self.patch_rel32(done, self.code.len());
                }
                if value.is_none() {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                self.emit_load_val_word_r11(layout, *vec_val, 0);
                self.emit(&[0x49, 0x8b, 0x43, 0x08]); // MOV RAX, [R11 + 8] (AxVec.len)
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push" && args.len() == 1 => {
                if !self.jit_mode && !self.obj_mode {
                    return Err(
                        "`x86_64-fast` standalone cannot call runtime `axiom_vec_push` — use `--jit` or `axiom build`"
                            .into(),
                    );
                }
                // Inline fast path: if len < cap { data[len++] = val; } else { axiom_vec_push(h, val) }
                self.emit_load_val_word_r11(layout, *rv, 0); // R11 = AxVec* h
                self.emit_load_val_word_rax(layout, args[0].1, 0); // RAX = u64 val
                self.emit(&[0x49, 0x8b, 0x4b, 0x08]); // MOV RCX, [R11 + 8]  (len)
                self.emit(&[0x49, 0x3b, 0x4b, 0x10]); // CMP RCX, [R11 + 16] (cap)
                self.emit(&[0x0f, 0x83]); // JAE slow (unsigned len >= cap)
                let j_slow = self.code.len();
                self.emit_i32(0);
                self.emit(&[0x49, 0x8b, 0x13]); // MOV RDX, [R11]      (data)
                self.emit(&[0x48, 0x89, 0x04, 0xca]); // MOV [RDX + RCX*8], RAX
                self.emit(&[0x48, 0xff, 0xc1]); // INC RCX
                self.emit(&[0x49, 0x89, 0x4b, 0x08]); // MOV [R11 + 8], RCX  (len = len + 1)
                let j_done = self.emit_jmp_placeholder();
                let slow_pos = self.code.len();
                self.patch_rel32(j_slow, slow_pos);
                self.emit_mov_rr(7, 11); // MOV RDI, R11 (h)
                self.emit_mov_rr(6, 0); // MOV RSI, RAX (val)
                self.emit_x86_ext_rt_call("axiom_vec_push")?;
                let done_pos = self.code.len();
                self.patch_rel32(j_done, done_pos);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "__set_len" && args.len() == 1 => {
                self.emit_load_val_word_r11(layout, *rv, 0);
                self.emit_load_val_word_rax(layout, args[0].1, 0);
                self.emit(&[0x49, 0x89, 0x43, 0x08]); // MOV [R11 + 8], RAX
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push_unchecked" && args.len() == 1 => {
                // Proven-capacity 5-instruction fast path (no cap check, no slow C call!)
                self.emit_load_val_word_r11(layout, *rv, 0); // R11 = AxVec* h
                self.emit_load_val_word_rax(layout, args[0].1, 0); // RAX = u64 val
                self.emit(&[0x49, 0x8b, 0x4b, 0x08]); // MOV RCX, [R11 + 8]  (len)
                self.emit(&[0x49, 0x8b, 0x13]); // MOV RDX, [R11]      (data)
                self.emit(&[0x48, 0x89, 0x04, 0xca]); // MOV [RDX + RCX*8], RAX
                self.emit(&[0x48, 0xff, 0xc1]); // INC RCX
                self.emit(&[0x49, 0x89, 0x4b, 0x08]); // MOV [R11 + 8], RCX  (len = len + 1)
            }
            SsaOp::Print { args } if self.jit_mode || self.obj_mode => {
                for a in args {
                    let ty = layout.val_types.get(a).unwrap_or(&SsaType::U64);
                    self.emit_load_val_word_rax(layout, *a, 0);
                    if *ty == SsaType::F64 {
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                    } else {
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    }
                    self.emit_x86_ext_rt_call(crate::backend::console_part(ty))?;
                }
                self.emit_x86_ext_rt_call("axiom_console_end")?;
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
                        if ty == SsaType::F64 {
                            return Err("printing f64 requires the linked x86-64 runtime".into());
                        } else if ty == SsaType::Str {
                            // Inline NUL-terminated strlen + Linux SYS_write(1, RSI, RDX)
                            self.emit_load_val_word_rax(layout, *a, 0);
                            self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x84]); // TEST RAX, RAX; JZ .done
                            let j_null = self.code.len();
                            self.emit_i32(0);
                            self.emit(&[0x48, 0x89, 0xc6]); // MOV RSI, RAX
                            self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
                            self.emit(&[
                                0x80, 0x3c, 0x16, 0x00, // CMP BYTE PTR [RSI+RDX], 0
                                0x74, 0x05, // JE done (+5 = 3-byte INC + 2-byte JMP)
                                0x48, 0xff, 0xc2, // INC RDX
                                0xeb, 0xf5, // JMP -11 (back to CMP)
                            ]);
                            self.emit(&[0xb8, 0x01, 0x00, 0x00, 0x00]); // MOV EAX, 1 (SYS_write)
                            self.emit(&[0xbf, 0x01, 0x00, 0x00, 0x00]); // MOV EDI, 1 (stdout)
                            self.emit(&[0x0f, 0x05]); // SYSCALL
                            let done = self.code.len();
                            self.patch_rel32(j_null, done);
                        } else if ty == SsaType::Bool {
                            self.emit_load_val_word_rax(layout, *a, 0);
                            self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x84]); // TEST RAX, RAX; JZ .false
                            let j_false = self.code.len();
                            self.emit_i32(0);
                            self.emit_write_literal(b"true");
                            self.emit(&[0xe9]); // JMP .done
                            let j_done = self.code.len();
                            self.emit_i32(0);
                            let false_pos = self.code.len();
                            self.patch_rel32(j_false, false_pos);
                            self.emit_write_literal(b"false");
                            let done_pos = self.code.len();
                            self.patch_rel32(j_done, done_pos);
                        } else {
                            self.emit_load_val_word_rax(layout, *a, 0);
                            self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                            let helper = if ty == SsaType::I64 {
                                self.needs_print_i64 = true;
                                "__axiom_x64_print_i64"
                            } else {
                                self.needs_print_u64 = true;
                                "__axiom_x64_print_u64"
                            };
                            self.emit(&[0xe8]);
                            let p = self.code.len();
                            self.emit_i32(0);
                            self.call_patches.push((p, helper.to_string()));
                        }
                    }
                }
                self.emit_write_literal(b"\n");
            }
            SsaOp::Assert { cond, fault } => {
                self.emit_load_val_word_rax(layout, *cond, 0);
                self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x84]); // TEST RAX, RAX; JZ fault
                self.emit_fault_target(*fault);
            }
            SsaOp::Trap => {
                self.emit(&[0xe9]); // JMP fault
                self.emit_fault_target(Fault::Declared);
            }
            SsaOp::CtxLoad { ctx_ptr, idx, .. } => {
                self.emit_load_val_word_r11(layout, *ctx_ptr, 0);
                self.emit(&[0x49, 0x8b, 0x83]); // MOV RAX, [R11 + idx*8]
                self.emit_i32((*idx * 8) as i32);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::ParForCall {
                start,
                end,
                worker,
                captures,
            } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xec]);
                    self.emit_u32(cap_bytes as u32);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word_rax(layout, cv, 0);
                        self.emit(&[0x48, 0x89, 0x84, 0x24]); // MOV [RSP + ci*8], RAX
                        self.emit_i32((ci * 8) as i32);
                    }
                }
                if self.jit_mode || self.obj_mode {
                    self.cur_fn_used_abs_addr = true;
                    // SysV AMD64: RDI=start, RSI=end, RDX=worker_fn, RCX=ctx
                    self.emit_load_val_word_argreg(layout, *start, 0, 0); // RDI
                    self.emit_load_val_word_argreg(layout, *end, 0, 1); // RSI
                    self.emit(&[0x48, 0x8d, 0x15]); // LEA RDX, [RIP + rel32]
                    let rel_pos = self.code.len();
                    self.emit_i32(0);
                    self.fn_addr_patches.push((rel_pos, worker.clone()));
                    if cap_bytes > 0 {
                        self.emit(&[0x48, 0x89, 0xe1]); // MOV RCX, RSP
                    } else {
                        self.emit(&[0x31, 0xc9]); // XOR ECX, ECX
                    }
                    self.emit_x86_ext_rt_call("axiom_ws_parallel_for")?;
                } else {
                    if cap_bytes > 0 {
                        self.emit(&[0x48, 0x89, 0xe2]); // MOV RDX, RSP
                    } else {
                        self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
                    }
                    self.emit_load_val_word_argreg(layout, *start, 0, 0); // RDI = start
                    self.emit_load_val_word_argreg(layout, *end, 0, 1); // RSI = end
                    self.emit(&[0xe8]);
                    let p = self.code.len();
                    self.emit_i32(0);
                    self.call_patches.push((p, worker.clone()));
                }
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xc4]);
                    self.emit_u32(cap_bytes as u32);
                }
            }
            SsaOp::ParallelCall { workers, captures } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xec]);
                    self.emit_u32(cap_bytes as u32);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word_rax(layout, cv, 0);
                        self.emit(&[0x48, 0x89, 0x84, 0x24]);
                        self.emit_i32((ci * 8) as i32);
                    }
                }
                if (self.jit_mode || self.obj_mode) && workers.len() > 1 {
                    let n = workers.len();
                    let arr_bytes = (n * 8).div_ceil(16) * 16;
                    self.emit(&[0x48, 0x81, 0xec]);
                    self.emit_u32((2 * arr_bytes) as u32);
                    self.cur_fn_used_abs_addr = true;
                    if cap_bytes > 0 {
                        self.emit(&[0x48, 0x8d, 0x94, 0x24]); // LEA RDX, [RSP + 2*arr_bytes]
                        self.emit_i32((2 * arr_bytes) as i32);
                    } else {
                        self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
                    }
                    for (wi, w) in workers.iter().enumerate() {
                        self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                        let rel_pos = self.code.len();
                        self.emit_i32(0);
                        self.fn_addr_patches.push((rel_pos, w.clone()));
                        self.emit(&[0x48, 0x89, 0x84, 0x24]); // MOV [RSP + wi*8], RAX
                        self.emit_i32((wi * 8) as i32);
                        self.emit(&[0x48, 0x89, 0x94, 0x24]); // MOV [RSP + arr_bytes + wi*8], RDX
                        self.emit_i32((arr_bytes + wi * 8) as i32);
                    }
                    self.emit_imm64_rax(n as u64);
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX (count)
                    self.emit(&[0x48, 0x89, 0xe6]); // MOV RSI, RSP (fns)
                    self.emit(&[0x48, 0x8d, 0x94, 0x24]); // LEA RDX, [RSP + arr_bytes] (ctxs)
                    self.emit_i32(arr_bytes as i32);
                    self.emit_x86_ext_rt_call("axiom_ws_parallel_tasks")?;
                    self.emit(&[0x48, 0x81, 0xc4]);
                    self.emit_u32((2 * arr_bytes + cap_bytes) as u32);
                } else {
                    for w in workers {
                        if cap_bytes > 0 {
                            self.emit(&[0x48, 0x89, 0xe7]); // MOV RDI, RSP
                        } else {
                            self.emit(&[0x31, 0xff]); // XOR EDI, EDI
                        }
                        self.emit(&[0xe8]);
                        let p = self.code.len();
                        self.emit_i32(0);
                        self.call_patches.push((p, w.clone()));
                    }
                    if cap_bytes > 0 {
                        self.emit(&[0x48, 0x81, 0xc4]);
                        self.emit_u32(cap_bytes as u32);
                    }
                }
            }
            SsaOp::GlobalClockNow => {
                self.emit_x86_c_runtime_call("axiom_clock_now", &[], layout, false, Some(false))?;
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::GlobalRandNext => {
                self.emit_x86_c_runtime_call(
                    "axiom_rand_next_u64",
                    &[],
                    layout,
                    false,
                    Some(false),
                )?;
                self.emit_store_val_word_rax(layout, inst.id, 0);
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
                if let Some(words) = call.buffer {
                    self.emit(&[0x48, 0x81, 0xec]); // SUB RSP, bytes
                    self.emit_u32(bytes as u32);
                    for (i, word) in words.into_iter().enumerate() {
                        match word {
                            Word::Imm(n) => self.emit_imm64_rax(n),
                            Word::Val(v) => self.emit_load_val_word_rax(layout, v, 0),
                        }
                        self.emit_store_rsp_word_rax(i);
                    }
                    self.emit_mov_rr(X86_ARG_REGS[call.args.len()], 4);
                }
                for (i, word) in call.args.into_iter().enumerate() {
                    match word {
                        Word::Imm(n) => {
                            self.emit_imm64_rax(n);
                            self.emit_mov_rr(X86_ARG_REGS[i], 0);
                        }
                        Word::Val(v) => self.emit_load_val_word_argreg(layout, v, 0, i),
                    }
                }
                self.emit_x86_ext_rt_call(call.symbol)?;
                if bytes != 0 {
                    self.emit(&[0x48, 0x81, 0xc4]); // ADD RSP, bytes
                    self.emit_u32(bytes as u32);
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::GlobalAuditRecord
            | SsaOp::MethodCall { .. }
            | SsaOp::LoadVar(_)
            | SsaOp::StoreVar(_, _) => {
                return Err(format!(
                    "`x86_64-fast` backend does not support SSA op `{:?}` — use `axiom build`",
                    inst.op
                ));
            }
        }
        Ok(())
    }
}
