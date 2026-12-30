use super::*;
use crate::backend::integer::{needs_check, Fault};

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
                        BinOp::Ne => "une", // NaN compares unequal, including to itself.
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
        // Two containers are equal if they are the same one.
        let [l, r] = [l, r].map(|side| match side.ty {
            TypeExpr::Named(_) => LlvmVal {
                reg: self.emit_llvm_coerce(&side, &TypeExpr::U64, ir),
                ty: TypeExpr::U64,
            },
            _ => side,
        });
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
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let reg = self.emit_integer_arithmetic(*op, &l.reg, &r.reg, is_signed, proven, ir);
                Ok(LlvmVal { reg, ty: res_ty })
            }
            BinOp::Div | BinOp::Mod => {
                let reg = self.emit_integer_division(*op, &l.reg, &r.reg, is_signed, proven, ir);
                Ok(LlvmVal { reg, ty: res_ty })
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
                // LLVM shifts are poison for counts >= the bit width.
                let rhs = if matches!(op, BinOp::Shl | BinOp::Shr) {
                    if let Ok(count) = r.reg.parse::<i128>() {
                        (count & 63).to_string()
                    } else {
                        let masked = self.tmp();
                        ir.push_str(&format!("  {masked} = and i64 {}, 63\n", r.reg));
                        masked
                    }
                } else {
                    r.reg
                };
                ir.push_str(&format!("  {out} = {instr} i64 {}, {rhs}\n", l.reg));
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

    /// Both SSA emitters end predecessor blocks in a dedicated exit label.
    /// Keep that edge intact when splitting a block for an integer guard.
    fn emit_integer_guard(&mut self, condition: &str, fault: Fault, ir: &mut String) {
        let trap = self.lbl("int_trap");
        let ok = self.lbl("int_ok");
        ir.push_str(&format!(
            "  br i1 {condition}, label %{trap}, label %{ok}\n\n\
             {trap}:\n\
             \x20 call void @axiom_fault(i32 {})\n\
             \x20 unreachable\n\n\
             {ok}:\n",
            fault as u8,
        ));
    }

    fn emit_integer_arithmetic(
        &mut self,
        op: BinOp,
        lhs: &str,
        rhs: &str,
        signed: bool,
        proven: bool,
        ir: &mut String,
    ) -> String {
        let instr = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            _ => unreachable!(),
        };
        let out = self.tmp();
        if !needs_check(op, proven, None) {
            self.elided_checks += 1;
            let nowrap = if signed { "nsw" } else { "nuw" };
            ir.push_str(&format!("  {out} = {instr} {nowrap} i64 {lhs}, {rhs}\n"));
            return out;
        }

        self.guarded_checks += 1;
        let prefix = if signed { "s" } else { "u" };
        let pair = self.tmp();
        let overflow = self.tmp();
        ir.push_str(&format!(
            "  {pair} = call {{ i64, i1 }} @llvm.{prefix}{instr}.with.overflow.i64(i64 {lhs}, i64 {rhs})\n\
             \x20 {out} = extractvalue {{ i64, i1 }} {pair}, 0\n\
             \x20 {overflow} = extractvalue {{ i64, i1 }} {pair}, 1\n"
        ));
        let fault = if op == BinOp::Sub && !signed {
            Fault::Underflow
        } else {
            Fault::Overflow
        };
        self.emit_integer_guard(&overflow, fault, ir);
        out
    }

    fn emit_integer_division(
        &mut self,
        op: BinOp,
        lhs: &str,
        rhs: &str,
        signed: bool,
        proven: bool,
        ir: &mut String,
    ) -> String {
        let divisor = rhs.parse::<i128>().ok();
        if needs_check(op, proven, divisor) {
            let zero = self.tmp();
            ir.push_str(&format!("  {zero} = icmp eq i64 {rhs}, 0\n"));
            self.emit_integer_guard(&zero, Fault::Zero, ir);
        }

        // Both sdiv and srem are undefined for MIN / -1. A divisor of 1
        // gives exactly Axiom's quotient MIN and remainder 0 in that case.
        let out = self.tmp();
        let safe;
        let rhs = if signed && divisor.is_some_and(|d| d as i64 == -1) {
            if op == BinOp::Mod {
                return "0".into();
            }
            ir.push_str(&format!("  {out} = sub i64 0, {lhs}\n"));
            return out;
        } else if signed && divisor.is_none() {
            let min = self.tmp();
            let neg_one = self.tmp();
            let exceptional = self.tmp();
            safe = self.tmp();
            ir.push_str(&format!(
                "  {min} = icmp eq i64 {lhs}, -9223372036854775808\n\
                 \x20 {neg_one} = icmp eq i64 {rhs}, -1\n\
                 \x20 {exceptional} = and i1 {min}, {neg_one}\n\
                 \x20 {safe} = select i1 {exceptional}, i64 1, i64 {rhs}\n"
            ));
            &safe
        } else {
            rhs
        };
        let instr = match (signed, op) {
            (true, BinOp::Div) => "sdiv",
            (false, BinOp::Div) => "udiv",
            (true, BinOp::Mod) => "srem",
            (false, BinOp::Mod) => "urem",
            _ => unreachable!(),
        };
        ir.push_str(&format!("  {out} = {instr} i64 {lhs}, {rhs}\n"));
        out
    }

    /// Inline accesses to the stable `AxVec` prefix (data, len, cap) independently of
    /// the trailing arena pointer and JIT slot. Use `!tbaa !9` (header) vs `!tbaa !10` (elements)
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
                   call void @axiom_fault(i32 {})\n\
                   unreachable\n\n\
                 {}:\n",
                len_p,
                h,
                len,
                len_p,
                ok,
                idx,
                len,
                ok,
                l_ok,
                l_oob,
                l_oob,
                Fault::Index as u8,
                l_ok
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
                   call void @axiom_fault(i32 {})\n\
                   unreachable\n\n\
                 {}:\n",
                len_p,
                h,
                len,
                len_p,
                ok,
                idx,
                len,
                ok,
                l_ok,
                l_oob,
                l_oob,
                Fault::Index as u8,
                l_ok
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

    /// `report` is the runtime call of the same access. It names the index and the length and
    /// ends the program, so only an access out of bounds makes a call, and LLVM can drop a
    /// check that an earlier one implies.
    pub(super) fn emit_packed_bounds_check(
        &mut self,
        h: &str,
        idx: &str,
        report: &str,
        ir: &mut String,
    ) {
        let len = self.emit_inline_vec_len(h, ir);
        let ok = self.tmp();
        let l_ok = self.lbl("packed_ok");
        let l_oob = self.lbl("packed_oob");
        ir.push_str(&format!(
            "  {ok} = icmp ult i64 {idx}, {len}\n\
             \x20 br i1 {ok}, label %{l_ok}, label %{l_oob}\n\n\
             {l_oob}:\n\
             \x20 call {report}\n\
             \x20 unreachable\n\n\
             {l_ok}:\n"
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
