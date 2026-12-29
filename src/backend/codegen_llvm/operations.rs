use super::*;

impl LlvmCodegen<'_> {
    pub(super) fn emit_binary_values(
        &mut self,
        op: &BinOp,
        l: LlvmVal,
        r: LlvmVal,
        proven: bool,
        ir: &mut String,
    ) -> Result<LlvmVal, String> {
        if l.ty == TypeExpr::F64 || r.ty == TypeExpr::F64 {
            let out = self.tmp();
            return match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                    let instr = if self.current_fn_fast_math {
                        match op {
                            BinOp::Add => "fadd fast",
                            BinOp::Sub => "fsub fast",
                            BinOp::Mul => "fmul fast",
                            BinOp::Div => "fdiv fast",
                            _ => "frem",
                        }
                    } else {
                        match op {
                            BinOp::Add => "fadd contract",
                            BinOp::Sub => "fsub contract",
                            BinOp::Mul => "fmul contract",
                            BinOp::Div => "fdiv",
                            _ => "frem",
                        }
                    };
                    ir.push_str(&format!(
                        "  {} = {} double {}, {}\n",
                        out, instr, l.reg, r.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::F64,
                    })
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let pred = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "one",
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        _ => "oge",
                    };
                    ir.push_str(&format!(
                        "  {} = fcmp {} double {}, {}\n",
                        out, pred, l.reg, r.reg
                    ));
                    Ok(LlvmVal {
                        reg: out,
                        ty: TypeExpr::Bool,
                    })
                }
                _ => Err(format!("unsupported float op {:?}", op)),
            };
        }
        let is_signed = l.ty == TypeExpr::I64 || r.ty == TypeExpr::I64;
        let res_ty = if is_signed {
            TypeExpr::I64
        } else {
            TypeExpr::U64
        };
        match op {
            BinOp::WrapAdd => {
                let out = self.tmp();
                ir.push_str(&format!("  {} = add i64 {}, {}\n", out, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::WrapSub => {
                let out = self.tmp();
                ir.push_str(&format!("  {} = sub i64 {}, {}\n", out, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::WrapMul => {
                let out = self.tmp();
                ir.push_str(&format!("  {} = mul i64 {}, {}\n", out, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::Add => {
                if !is_signed && proven {
                    self.elided_checks += 1;
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = add nuw i64 {}, {}\n", out, l.reg, r.reg));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: res_ty,
                    });
                }
                let reg = self.emit_checked_or_proven_arith(
                    AssignOp::AddAssign,
                    &l.reg,
                    &r.reg,
                    &res_ty,
                    ir,
                );
                Ok(LlvmVal { reg, ty: res_ty })
            }
            BinOp::Sub => {
                if !is_signed && proven {
                    self.elided_checks += 1;
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = sub nuw i64 {}, {}\n", out, l.reg, r.reg));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: res_ty,
                    });
                }
                let reg = self.emit_checked_or_proven_arith(
                    AssignOp::SubAssign,
                    &l.reg,
                    &r.reg,
                    &res_ty,
                    ir,
                );
                Ok(LlvmVal { reg, ty: res_ty })
            }
            BinOp::Mul => {
                if !is_signed && proven {
                    self.elided_checks += 1;
                    let out = self.tmp();
                    ir.push_str(&format!("  {} = mul nuw i64 {}, {}\n", out, l.reg, r.reg));
                    return Ok(LlvmVal {
                        reg: out,
                        ty: res_ty,
                    });
                }
                let reg = self.emit_checked_or_proven_mul(&l.reg, &r.reg, &res_ty, ir);
                Ok(LlvmVal { reg, ty: res_ty })
            }
            BinOp::Div => {
                let out = self.tmp();
                let instr = if is_signed { "sdiv" } else { "udiv" };
                ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::Mod => {
                let out = self.tmp();
                let instr = if is_signed { "srem" } else { "urem" };
                ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                let out = self.tmp();
                let instr = match op {
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    BinOp::Shl => "shl",
                    _ => {
                        if is_signed {
                            "ashr"
                        } else {
                            "lshr"
                        }
                    }
                };
                ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: res_ty,
                })
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let pred = match (op, is_signed) {
                    (BinOp::Eq, _) => "eq",
                    (BinOp::Ne, _) => "ne",
                    (BinOp::Lt, true) => "slt",
                    (BinOp::Lt, false) => "ult",
                    (BinOp::Le, true) => "sle",
                    (BinOp::Le, false) => "ule",
                    (BinOp::Gt, true) => "sgt",
                    (BinOp::Gt, false) => "ugt",
                    (BinOp::Ge, true) => "sge",
                    (BinOp::Ge, false) => "uge",
                    _ => unreachable!(),
                };
                let cmp_ty = if l.ty == TypeExpr::Bool { "i1" } else { "i64" };
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {} = icmp {} {} {}, {}\n",
                    out, pred, cmp_ty, l.reg, r.reg
                ));
                Ok(LlvmVal {
                    reg: out,
                    ty: TypeExpr::Bool,
                })
            }
            BinOp::And => {
                let out = self.tmp();
                ir.push_str(&format!("  {} = and i1 {}, {}\n", out, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: TypeExpr::Bool,
                })
            }
            BinOp::Or => {
                let out = self.tmp();
                ir.push_str(&format!("  {} = or i1 {}, {}\n", out, l.reg, r.reg));
                Ok(LlvmVal {
                    reg: out,
                    ty: TypeExpr::Bool,
                })
            }
        }
    }

    pub(super) fn emit_checked_or_proven_arith(
        &mut self,
        op: AssignOp,
        lhs: &str,
        rhs: &str,
        ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let is_u64 = matches!(ty, TypeExpr::U64 | TypeExpr::Key(_));
        let out = self.tmp();
        if matches!(ty, TypeExpr::F64) {
            let instr = match (op == AssignOp::AddAssign, self.current_fn_fast_math) {
                (true, true) => "fadd fast",
                (false, true) => "fsub fast",
                (true, false) => "fadd contract",
                (false, false) => "fsub contract",
            };
            ir.push_str(&format!("  {} = {} double {}, {}\n", out, instr, lhs, rhs));
            return out;
        }
        if !is_u64 {
            let instr = if op == AssignOp::AddAssign {
                "add"
            } else {
                "sub"
            };
            ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, lhs, rhs));
            return out;
        }
        if self.current_fn_proven {
            // PROOF-GUIDED OPTIMIZATION: Z3 proved overflow impossible -> zero runtime check!
            self.elided_checks += 1;
            let instr = if op == AssignOp::AddAssign {
                "add nuw"
            } else {
                "sub nuw"
            };
            ir.push_str(&format!("  {} = {} i64 {}, {}\n", out, instr, lhs, rhs));
            out
        } else {
            self.guarded_checks += 1;
            let intr = if op == AssignOp::AddAssign {
                "@llvm.uadd.with.overflow.i64"
            } else {
                "@llvm.usub.with.overflow.i64"
            };
            let pair = self.tmp();
            let ovf = self.tmp();
            let l_trap = self.lbl("ovf_trap");
            let l_ok = self.lbl("ovf_ok");
            ir.push_str(&format!(
                "  {} = call {{ i64, i1 }} {}(i64 {}, i64 {})\n\
                   {} = extractvalue {{ i64, i1 }} {}, 0\n\
                   {} = extractvalue {{ i64, i1 }} {}, 1\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_overflow()\n\
                   unreachable\n\n\
                 {}:\n",
                pair, intr, lhs, rhs, out, pair, ovf, pair, ovf, l_trap, l_ok, l_trap, l_ok
            ));
            out
        }
    }

    fn emit_checked_or_proven_mul(
        &mut self,
        lhs: &str,
        rhs: &str,
        ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let is_u64 = matches!(ty, TypeExpr::U64 | TypeExpr::Key(_));
        let out = self.tmp();
        if !is_u64 || self.current_fn_proven {
            if is_u64 {
                self.elided_checks += 1;
                ir.push_str(&format!("  {} = mul nuw i64 {}, {}\n", out, lhs, rhs));
            } else {
                ir.push_str(&format!("  {} = mul i64 {}, {}\n", out, lhs, rhs));
            }
            return out;
        }
        self.guarded_checks += 1;
        let pair = self.tmp();
        let ovf = self.tmp();
        let l_trap = self.lbl("mul_trap");
        let l_ok = self.lbl("mul_ok");
        ir.push_str(&format!(
            "  {} = call {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64 {}, i64 {})\n\
               {} = extractvalue {{ i64, i1 }} {}, 0\n\
               {} = extractvalue {{ i64, i1 }} {}, 1\n\
               br i1 {}, label %{}, label %{}\n\n\
             {}:\n\
               call void @__axiom_panic_overflow()\n\
               unreachable\n\n\
             {}:\n",
            pair, lhs, rhs, out, pair, ovf, pair, ovf, l_trap, l_ok, l_trap, l_ok
        ));
        out
    }

    /// Inline `AxVec { uint64_t* data; uint64_t len; uint64_t cap; AxArenaFrame* arena; }`
    /// memory operations directly into LLVM IR with `!tbaa !9` (header) vs `!tbaa !10` (elements)
    /// so LLVM proves `data[i]` never aliases `AxVec` header fields, hoists `data`/`len` out of
    /// loops, and vectorizes `Vec` fills & reductions into NEON/SSE2!
    pub(super) fn emit_inline_vec_len(&mut self, h: &str, ir: &mut String) -> String {
        let len_p = self.tmp();
        let out = self.tmp();
        ir.push_str(&format!(
            "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
               {} = load i64, ptr {}, align 8, !tbaa !9\n",
            len_p, h, out, len_p
        ));
        out
    }

    pub(super) fn emit_inline_vec_get(
        &mut self,
        h: &str,
        idx: &str,
        unchecked: bool,
        ir: &mut String,
    ) -> String {
        if !unchecked {
            let len_p = self.tmp();
            let len = self.tmp();
            let ok = self.tmp();
            let l_ok = self.lbl("vget_ok");
            let l_oob = self.lbl("vget_oob");
            ir.push_str(&format!(
                "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
                   {} = load i64, ptr {}, align 8, !tbaa !9\n\
                   {} = icmp ult i64 {}, {}\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_oob()\n\
                   unreachable\n\n\
                 {}:\n",
                len_p, h, len, len_p, ok, idx, len, ok, l_ok, l_oob, l_oob, l_ok
            ));
        }
        let data = self.tmp();
        let ep = self.tmp();
        let out = self.tmp();
        ir.push_str(&format!(
            "  {} = load ptr, ptr {}, align 8, !tbaa !9\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               {} = load i64, ptr {}, align 8, !tbaa !10\n",
            data, h, ep, data, idx, out, ep
        ));
        out
    }

    pub(super) fn emit_inline_vec_set(
        &mut self,
        h: &str,
        idx: &str,
        val: &str,
        unchecked: bool,
        ir: &mut String,
    ) {
        if !unchecked {
            let len_p = self.tmp();
            let len = self.tmp();
            let ok = self.tmp();
            let l_ok = self.lbl("vset_ok");
            let l_oob = self.lbl("vset_oob");
            ir.push_str(&format!(
                "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
                   {} = load i64, ptr {}, align 8, !tbaa !9\n\
                   {} = icmp ult i64 {}, {}\n\
                   br i1 {}, label %{}, label %{}\n\n\
                 {}:\n\
                   call void @__axiom_panic_oob()\n\
                   unreachable\n\n\
                 {}:\n",
                len_p, h, len, len_p, ok, idx, len, ok, l_ok, l_oob, l_oob, l_ok
            ));
        }
        let data = self.tmp();
        let ep = self.tmp();
        ir.push_str(&format!(
            "  {} = load ptr, ptr {}, align 8, !tbaa !9\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               store i64 {}, ptr {}, align 8, !tbaa !10\n",
            data, h, ep, data, idx, val, ep
        ));
    }

    pub(super) fn emit_inline_vec_set_len(&mut self, h: &str, new_len: &str, ir: &mut String) {
        let len_p = self.tmp();
        ir.push_str(&format!(
            "  {len_p} = getelementptr inbounds i8, ptr {h}, i64 8\n\
             \x20 store i64 {new_len}, ptr {len_p}, align 8, !tbaa !9\n"
        ));
    }

    /// Proven-capacity `Vec.push` (`with_capacity(n)` + `0..n` loop): no grow branch, TBAA-tagged
    /// so LLVM hoists `data` out of the loop, sinks `len` store, and auto-vectorizes the fill!
    pub(super) fn emit_inline_vec_push_unchecked(&mut self, h: &str, val: &str, ir: &mut String) {
        let len_p = self.tmp();
        let len = self.tmp();
        let data = self.tmp();
        let ep = self.tmp();
        let nlen = self.tmp();
        ir.push_str(&format!(
            "  {len_p} = getelementptr inbounds i8, ptr {h}, i64 8\n\
             \x20 {len} = load i64, ptr {len_p}, align 8, !tbaa !9\n\
             \x20 {data} = load ptr, ptr {h}, align 8, !tbaa !9\n\
             \x20 {ep} = getelementptr inbounds i64, ptr {data}, i64 {len}\n\
             \x20 store i64 {val}, ptr {ep}, align 8, !tbaa !10\n\
             \x20 {nlen} = add nuw i64 {len}, 1\n\
             \x20 store i64 {nlen}, ptr {len_p}, align 8, !tbaa !9\n"
        ));
    }

    pub(super) fn emit_inline_vec_push(&mut self, h: &str, val: &str, ir: &mut String) {
        let len_p = self.tmp();
        let len = self.tmp();
        let cap_p = self.tmp();
        let cap = self.tmp();
        let ok = self.tmp();
        let l_fast = self.lbl("vpush_fast");
        let l_grow = self.lbl("vpush_grow");
        let l_done = self.lbl("vpush_done");
        let data = self.tmp();
        let ep = self.tmp();
        let nlen = self.tmp();
        ir.push_str(&format!(
            "  {} = getelementptr inbounds i8, ptr {}, i64 8\n\
               {} = load i64, ptr {}, align 8, !tbaa !9\n\
               {} = getelementptr inbounds i8, ptr {}, i64 16\n\
               {} = load i64, ptr {}, align 8, !tbaa !9\n\
               {} = icmp ult i64 {}, {}\n\
               br i1 {}, label %{}, label %{}\n\n\
             {}:\n\
               {} = load ptr, ptr {}, align 8, !tbaa !9\n\
               {} = getelementptr inbounds i64, ptr {}, i64 {}\n\
               store i64 {}, ptr {}, align 8, !tbaa !10\n\
               {} = add nuw i64 {}, 1\n\
               store i64 {}, ptr {}, align 8, !tbaa !9\n\
               br label %{}\n\n\
             {}:\n\
               call void @axiom_vec_push(ptr {}, i64 {})\n\
               br label %{}\n\n\
             {}:\n",
            len_p,
            h,
            len,
            len_p,
            cap_p,
            h,
            cap,
            cap_p,
            ok,
            len,
            cap,
            ok,
            l_fast,
            l_grow,
            l_fast,
            data,
            h,
            ep,
            data,
            len,
            val,
            ep,
            nlen,
            len,
            nlen,
            len_p,
            l_done,
            l_grow,
            h,
            val,
            l_done,
            l_done
        ));
    }

    pub(super) fn emit_inline_vec_u8_push(&mut self, h: &str, val: &str, ir: &mut String) {
        let len_p = self.tmp();
        let len = self.tmp();
        let cap_p = self.tmp();
        let cap = self.tmp();
        let ok = self.tmp();
        let l_fast = self.lbl("vu8push_fast");
        let l_grow = self.lbl("vu8push_grow");
        let l_done = self.lbl("vu8push_done");
        let data = self.tmp();
        let ep = self.tmp();
        let bval = self.tmp();
        let nlen = self.tmp();
        ir.push_str(&format!(
            "  {len_p} = getelementptr inbounds i8, ptr {h}, i64 8\n\
             \x20 {len} = load i64, ptr {len_p}, !tbaa !9\n\
             \x20 {cap_p} = getelementptr inbounds i8, ptr {h}, i64 16\n\
             \x20 {cap} = load i64, ptr {cap_p}, !tbaa !9\n\
             \x20 {ok} = icmp ult i64 {len}, {cap}\n\
             \x20 br i1 {ok}, label %{l_fast}, label %{l_grow}\n\n\
             {l_fast}:\n\
             \x20 {data} = load ptr, ptr {h}, !tbaa !9\n\
             \x20 {ep} = getelementptr inbounds i8, ptr {data}, i64 {len}\n\
             \x20 {bval} = trunc i64 {val} to i8\n\
             \x20 store i8 {bval}, ptr {ep}, !tbaa !10\n\
             \x20 {nlen} = add nuw i64 {len}, 1\n\
             \x20 store i64 {nlen}, ptr {len_p}, !tbaa !9\n\
             \x20 br label %{l_done}\n\n\
             {l_grow}:\n\
             \x20 call void @axiom_vec_u8_push(ptr {h}, i64 {val})\n\
             \x20 br label %{l_done}\n\n\
             {l_done}:\n"
        ));
    }

    pub(super) fn emit_inline_vec_f32_push(&mut self, h: &str, val: &str, ir: &mut String) {
        let len_p = self.tmp();
        let len = self.tmp();
        let cap_p = self.tmp();
        let cap = self.tmp();
        let ok = self.tmp();
        let l_fast = self.lbl("vf32push_fast");
        let l_grow = self.lbl("vf32push_grow");
        let l_done = self.lbl("vf32push_done");
        let data = self.tmp();
        let ep = self.tmp();
        let fval = self.tmp();
        let nlen = self.tmp();
        ir.push_str(&format!(
            "  {len_p} = getelementptr inbounds i8, ptr {h}, i64 8\n\
             \x20 {len} = load i64, ptr {len_p}, !tbaa !9\n\
             \x20 {cap_p} = getelementptr inbounds i8, ptr {h}, i64 16\n\
             \x20 {cap} = load i64, ptr {cap_p}, !tbaa !9\n\
             \x20 {ok} = icmp ult i64 {len}, {cap}\n\
             \x20 br i1 {ok}, label %{l_fast}, label %{l_grow}\n\n\
             {l_fast}:\n\
             \x20 {data} = load ptr, ptr {h}, !tbaa !9\n\
             \x20 {ep} = getelementptr inbounds float, ptr {data}, i64 {len}\n\
             \x20 {fval} = fptrunc double {val} to float\n\
             \x20 store float {fval}, ptr {ep}, !tbaa !10\n\
             \x20 {nlen} = add nuw i64 {len}, 1\n\
             \x20 store i64 {nlen}, ptr {len_p}, !tbaa !9\n\
             \x20 br label %{l_done}\n\n\
             {l_grow}:\n\
             \x20 call void @axiom_vec_f32_push(ptr {h}, double {val})\n\
             \x20 br label %{l_done}\n\n\
             {l_done}:\n"
        ));
    }
}
