//! LLVM consumes promoted SSA before machine optimizations. Those passes can
//! speculate arithmetic, while LLVM must retain checked operations and traps.
use super::*;
use crate::ssa::{SsaFn, SsaOp, SsaType, Terminator, ValueId};
use std::fmt::Write;

impl LlvmCodegen {
    fn aggregate_lanes(&self, ty: &TypeExpr) -> Option<Vec<(String, String)>> {
        let TypeExpr::Named(n) = ty else { return None };
        if let Some(def) = self.structs.get(n) {
            return Some(
                def.fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (i.to_string(), self.llvm_ty(&f.ty)))
                    .collect(),
            );
        }
        let ts = self.typestates.get(n)?;
        let mut lanes = vec![("0".into(), "i64".into())];
        if ts.variants.iter().any(|v| !v.fields.is_empty()) {
            lanes.push(("1, 0".into(), "i64".into()));
        }
        Some(lanes)
    }

    pub(super) fn emit_ssa_body(&mut self, f: &FnDef, ssa: &SsaFn) -> Option<String> {
        let mut ir = String::from("  ; SSA direct\n");
        let mut params = Vec::new();
        for p in &f.params {
            let arg = format!("%arg_{}", p.name);
            if let Some(lanes) = self.aggregate_lanes(&p.ty) {
                for (idx, _) in lanes {
                    let lane = format!("%lane{}", params.len());
                    writeln!(
                        ir,
                        "  {lane} = extractvalue {} {arg}, {idx}",
                        self.llvm_ty(&p.ty)
                    )
                    .ok()?;
                    params.push(lane);
                }
            } else {
                params.push(arg);
            }
        }
        if params.len() != ssa.params.len() {
            return None;
        }
        let rpo = ssa.compute_rpo();
        let mut values: BTreeMap<ValueId, LlvmVal> = BTreeMap::new();
        let mut bodies = BTreeMap::new();
        writeln!(ir, "  br label %bb{}", ssa.entry).ok()?;
        for &id in &rpo {
            let bb = &ssa.blocks[id];
            let body = bodies.entry(id).or_insert_with(String::new);
            for phi in &bb.phis {
                values.insert(
                    phi.id,
                    LlvmVal {
                        reg: format!("%phi{}", phi.id),
                        ty: phi.ty.to_type_expr(),
                    },
                );
            }
            for inst in &bb.insts {
                let ty = inst.ty.to_type_expr();
                let reg = |v: &ValueId| values.get(v).map(|v| v.reg.as_str());
                let out = match &inst.op {
                    SsaOp::Param(i, _) => params.get(*i)?.clone(),
                    SsaOp::ConstInt(x) => x.to_string(),
                    SsaOp::ConstFloat(x) => format!("0x{:016X}", x.to_bits()),
                    SsaOp::ConstBool(x) => x.to_string(),
                    SsaOp::BinOp { op, lhs, rhs } => {
                        // Short-circuit operators require lazy RHS evaluation.
                        if matches!(op, BinOp::And | BinOp::Or) {
                            return None;
                        }
                        let l = values.get(lhs)?.clone();
                        let r = values.get(rhs)?.clone();
                        if self.llvm_ty(&l.ty) != self.llvm_ty(&r.ty) {
                            return None;
                        }
                        self.emit_binary_values(op, l, r, false, body).ok()?.reg
                    }
                    SsaOp::UnaryOp { op, val } => {
                        let dst = self.tmp();
                        let code = match op {
                            UnaryOp::Not => "xor i1 true,",
                            UnaryOp::Neg if ty == TypeExpr::F64 => "fneg double",
                            UnaryOp::Neg => "sub i64 0,",
                        };
                        writeln!(body, "  {dst} = {code} {}", reg(val)?).ok()?;
                        dst
                    }
                    SsaOp::Call { callee, args, .. } | SsaOp::RuntimeCall { callee, args } => {
                        let mut operands = Vec::new();
                        let runtime = matches!(inst.op, SsaOp::RuntimeCall { .. });
                        let symbol = if runtime {
                            for (_, a) in args {
                                let v = values.get(a)?;
                                operands.push(format!("{} {}", self.llvm_ty(&v.ty), v.reg));
                            }
                            callee.clone()
                        } else {
                            let def = self.fns.get(callee)?;
                            if def.ret_ty != ty {
                                return None;
                            }
                            let mut actual = args.iter();
                            for p in &def.params {
                                if p.mode != ParamMode::Read {
                                    return None;
                                }
                                let lty = self.llvm_ty(&p.ty);
                                if let Some(lanes) = self.aggregate_lanes(&p.ty) {
                                    let mut agg = "zeroinitializer".to_string();
                                    for (idx, lane_ty) in lanes {
                                        let v = values.get(&actual.next()?.1)?;
                                        if self.llvm_ty(&v.ty) != lane_ty {
                                            return None;
                                        }
                                        let dst = format!("%agg{}.{}", inst.id, actual.len());
                                        writeln!(body,"  {dst} = insertvalue {lty} {agg}, {lane_ty} {}, {idx}",v.reg).ok()?;
                                        agg = dst;
                                    }
                                    operands.push(format!("{lty} {agg}"));
                                } else {
                                    let v = values.get(&actual.next()?.1)?;
                                    if self.llvm_ty(&v.ty) != lty {
                                        return None;
                                    }
                                    operands.push(format!("{lty} {}", v.reg));
                                }
                            }
                            if actual.next().is_some() {
                                return None;
                            }
                            format!("axiom_fn_{callee}")
                        };
                        let args = operands.join(", ");
                        if runtime && ty == TypeExpr::Unit {
                            writeln!(body, "  call void @{symbol}({args})").ok()?;
                            "0".into()
                        } else {
                            let dst = self.tmp();
                            if runtime && ty == TypeExpr::Bool {
                                writeln!(body,"  {dst}.byte = call i8 @{symbol}({args})\n  {dst} = icmp ne i8 {dst}.byte, 0").ok()?;
                            } else {
                                writeln!(
                                    body,
                                    "  {dst} = call {} @{symbol}({args})",
                                    self.llvm_ty(&ty)
                                )
                                .ok()?;
                            }
                            dst
                        }
                    }
                    SsaOp::VecGet {
                        vec_val,
                        idx,
                        unchecked,
                        ..
                    } if inst.ty == SsaType::U64 => {
                        self.emit_inline_vec_get(reg(vec_val)?, reg(idx)?, *unchecked, body)
                    }
                    SsaOp::VecSet {
                        vec_val,
                        idx,
                        val,
                        unchecked,
                        ..
                    } if values.get(val)?.ty == TypeExpr::U64 => {
                        self.emit_inline_vec_set(
                            reg(vec_val)?,
                            reg(idx)?,
                            reg(val)?,
                            *unchecked,
                            body,
                        );
                        "0".into()
                    }
                    SsaOp::VecLen { vec_val, .. } => self.emit_inline_vec_len(reg(vec_val)?, body),
                    SsaOp::MethodCall {
                        receiver_val,
                        method,
                        args,
                        ..
                    } => {
                        let dst = self.tmp();
                        match (receiver_val, method.as_str(), args.as_slice()) {
                            (None, "new", []) => {
                                writeln!(body, "  {dst} = call ptr @axiom_vec_new()").ok()?
                            }
                            (Some(v), "push", [(_, a)]) if values.get(a)?.ty == TypeExpr::U64 => {
                                self.emit_inline_vec_push(reg(v)?, reg(a)?, body)
                            }
                            (Some(v), "sum" | "pop", []) if ty == TypeExpr::U64 => writeln!(
                                body,
                                "  {dst} = call i64 @axiom_vec_{method}(ptr {})",
                                reg(v)?
                            )
                            .ok()?,
                            (Some(v), "__drop", []) => {
                                writeln!(body, "  call void @axiom_vec_drop(ptr {})", reg(v)?)
                                    .ok()?
                            }
                            _ => return None,
                        }
                        if ty == TypeExpr::Unit {
                            "0".into()
                        } else {
                            dst
                        }
                    }
                    _ => return None,
                };
                values.insert(inst.id, LlvmVal { ty, reg: out });
            }
            // Arithmetic and bounds checks may split blocks. Give every
            // outgoing edge a stable predecessor name for loop phis.
            writeln!(body, "  br label %exit{id}\nexit{id}:").ok()?;
            match bb.term {
                Terminator::Jump(b) => writeln!(body, "  br label %bb{b}"),
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    let v = values.get(&cond)?;
                    if v.ty != TypeExpr::Bool {
                        return None;
                    }
                    writeln!(
                        body,
                        "  br i1 {}, label %bb{then_bb}, label %bb{else_bb}",
                        v.reg
                    )
                }
                Terminator::Return(v) => {
                    let ret = self.llvm_ty(&f.ret_ty);
                    let r = match v {
                        Some(v) if self.llvm_ty(&values.get(&v)?.ty) == ret => &values.get(&v)?.reg,
                        None => "zeroinitializer",
                        _ => return None,
                    };
                    writeln!(body, "  ret {ret} {r}")
                }
                Terminator::Unreachable => writeln!(body, "  unreachable"),
            }
            .ok()?;
        }
        for id in rpo {
            writeln!(ir, "bb{id}:").ok()?;
            for phi in &ssa.blocks[id].phis {
                let ty = self.llvm_ty(&phi.ty.to_type_expr());
                let mut pairs = Vec::new();
                for (pred, v) in &phi.incoming {
                    let value = values.get(v)?;
                    if self.llvm_ty(&value.ty) != ty {
                        return None;
                    }
                    pairs.push(format!("[ {}, %exit{pred} ]", value.reg));
                }
                if pairs.is_empty() {
                    return None;
                }
                writeln!(ir, "  %phi{} = phi {ty} {}", phi.id, pairs.join(", ")).ok()?;
            }
            ir.push_str(bodies.get(&id)?);
        }
        Some(ir)
    }
}
