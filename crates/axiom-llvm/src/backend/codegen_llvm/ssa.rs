//! Unified LLVM IR emission from Middle-End SSA IR (`SsaFn`).
//!
//! 100% of Axiom functions compile through `SsaFn` — ZERO AST fallback:
//! - Promoted scalar/vector functions hit `emit_ssa_body` (`; SSA direct`).
//! - All remaining functions (aggregates, tables, `mut` params, strings, concurrency,
//!   extern calls, arena, match) hit `emit_full_ssa_body` on the same `SsaFn` IR.

use super::*;
use crate::backend::integer::Fault;
use crate::ssa::{BlockId, SsaFn, SsaOp, SsaTableOp, SsaType, SsaWorkerKind, Terminator, ValueId};
use std::fmt::Write;

impl LlvmCodegen<'_> {
    fn aggregate_lanes(&self, ty: &TypeExpr) -> Option<Vec<(String, String)>> {
        let TypeExpr::Named(n) = ty else { return None };
        if let Some(def) = self.structs.get(n.as_str()) {
            return Some(
                def.fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        (
                            self.records[n.as_str()].indices[i].to_string(),
                            self.llvm_ty(&f.ty),
                        )
                    })
                    .collect(),
            );
        }
        let ts = self.typestates.get(n.as_str())?;
        let mut lanes = vec![("0".into(), "i64".into())];
        if ts.variants.iter().any(|v| !v.fields.is_empty()) {
            lanes.push(("1, 0".into(), "i64".into()));
        }
        Some(lanes)
    }

    fn emit_assert(&mut self, cond: &str, fault: Fault, ir: &mut String) {
        let ok = self.lbl("assert_ok");
        let fail = self.lbl("assert_fail");
        ir.push_str(&format!(
            "  br i1 {cond}, label %{ok}, label %{fail}\n\n{fail}:\n  call void @axiom_fault(i32 {})\n  unreachable\n\n{ok}:\n",
            fault as u8,
        ));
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
            let body = bodies.entry(id).or_default();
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
                        if matches!(op, BinOp::And | BinOp::Or) {
                            return None;
                        }
                        let l = values.get(lhs)?.clone();
                        let r = values.get(rhs)?.clone();
                        if self.llvm_ty(&l.ty) != self.llvm_ty(&r.ty) {
                            return None;
                        }
                        self.emit_binary_values(op, l, r, body).ok()?.reg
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
                            let def = self.fns.get(callee.as_str())?;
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
                                        writeln!(
                                            body,
                                            "  {dst} = insertvalue {lty} {agg}, {lane_ty} {}, {idx}",
                                            v.reg
                                        )
                                        .ok()?;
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
                                writeln!(
                                    body,
                                    "  {dst}.byte = call i8 @{symbol}({args})\n  {dst} = icmp ne i8 {dst}.byte, 0"
                                )
                                .ok()?;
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
                    } if inst.ty == SsaType::U64
                        && matches!(values.get(idx)?.ty, TypeExpr::U64 | TypeExpr::I64) =>
                    {
                        self.emit_inline_vec_get(reg(vec_val)?, reg(idx)?, *unchecked, body)
                    }
                    SsaOp::VecSet {
                        vec_val,
                        idx,
                        val,
                        unchecked,
                        ..
                    } if matches!(values.get(idx)?.ty, TypeExpr::U64 | TypeExpr::I64)
                        && matches!(
                            values.get(val)?.ty,
                            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64
                        ) =>
                    {
                        let vreg = if values.get(val)?.ty == TypeExpr::F64 {
                            let bc = self.tmp();
                            writeln!(body, "  {bc} = bitcast double {} to i64", reg(val)?).ok()?;
                            bc
                        } else {
                            reg(val)?.to_string()
                        };
                        self.emit_inline_vec_set(reg(vec_val)?, reg(idx)?, &vreg, *unchecked, body);
                        "0".into()
                    }
                    SsaOp::Select {
                        cond,
                        then_val,
                        else_val,
                    } => {
                        let c = values.get(cond)?;
                        let t = values.get(then_val)?;
                        let e = values.get(else_val)?;
                        if c.ty != TypeExpr::Bool || self.llvm_ty(&t.ty) != self.llvm_ty(&e.ty) {
                            return None;
                        }
                        let dst = self.tmp();
                        writeln!(
                            body,
                            "  {dst} = select i1 {}, {} {}, {} {}",
                            c.reg,
                            self.llvm_ty(&ty),
                            t.reg,
                            self.llvm_ty(&ty),
                            e.reg
                        )
                        .ok()?;
                        dst
                    }
                    SsaOp::IntToBool(v) => {
                        let v = values.get(v)?.clone();
                        let word = self.box_ty_to_i64(&v.reg, &v.ty, body);
                        let dst = self.tmp();
                        writeln!(body, "  {dst} = icmp ne i64 {word}, 0").ok()?;
                        dst
                    }
                    SsaOp::Load { ptr, .. } => {
                        let dst = self.tmp();
                        writeln!(
                            body,
                            "  {dst} = load {}, ptr {}",
                            self.llvm_ty(&ty),
                            reg(ptr)?
                        )
                        .ok()?;
                        dst
                    }
                    SsaOp::Store { ptr, val } => {
                        let val = values.get(val)?.clone();
                        let word = self.box_ty_to_i64(&val.reg, &val.ty, body);
                        writeln!(body, "  store i64 {word}, ptr {}", reg(ptr)?).ok()?;
                        "0".into()
                    }
                    SsaOp::Assert { cond, fault } if values.get(cond)?.ty == TypeExpr::Bool => {
                        self.emit_assert(reg(cond)?, *fault, body);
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
                            (None, "new" | "new_f64", []) => {
                                writeln!(body, "  {dst} = call ptr @axiom_vec_new()").ok()?
                            }
                            (None, "with_capacity" | "with_capacity_f64", [(_, cap)]) => writeln!(
                                body,
                                "  {dst} = call ptr @axiom_vec_with_capacity(i64 {})",
                                reg(cap)?
                            )
                            .ok()?,
                            (Some(v), "reserve", [(_, cap)]) => writeln!(
                                body,
                                "  call void @axiom_vec_reserve(ptr {}, i64 {})",
                                reg(v)?,
                                reg(cap)?
                            )
                            .ok()?,
                            (Some(v), "push", [(_, a)]) if values.get(a)?.ty == TypeExpr::U64 => {
                                self.emit_inline_vec_push(reg(v)?, reg(a)?, body)
                            }
                            (Some(v), "push_unchecked", [(_, a)])
                                if values.get(a)?.ty == TypeExpr::U64 =>
                            {
                                self.emit_inline_vec_push_unchecked(reg(v)?, reg(a)?, body)
                            }
                            (Some(v), "__set_len", [(_, n)]) => {
                                self.emit_inline_vec_set_len(reg(v)?, reg(n)?, body)
                            }
                            (Some(v), "wrapping_sum" | "pop", []) if ty == TypeExpr::U64 => {
                                let op = if method == "wrapping_sum" {
                                    "sum"
                                } else {
                                    "pop"
                                };
                                writeln!(
                                    body,
                                    "  {dst} = call i64 @axiom_vec_{op}(ptr {})",
                                    reg(v)?
                                )
                                .ok()?
                            }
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
            writeln!(body, "  br label %exit{id}\nexit{id}:").ok()?;
            match bb.term {
                Terminator::Jump(b) => {
                    // Emit 128-bit SIMD x4 interleave metadata on pure single-block branchless
                    // `VecGet` + `Select` reduction backedges so LLVM vectorizes `select i1` loops.
                    let is_select_vec_backedge = bb.preds == [b]
                        && ssa.blocks[b].preds.contains(&id)
                        && bb
                            .insts
                            .iter()
                            .any(|i| matches!(i.op, SsaOp::Select { .. }))
                        && bb.insts.iter().any(|i| {
                            matches!(
                                i.op,
                                SsaOp::VecGet {
                                    unchecked: true,
                                    ..
                                }
                            )
                        })
                        && bb.insts.iter().all(|i| {
                            !matches!(
                                i.op,
                                SsaOp::Call { .. }
                                    | SsaOp::RuntimeCall { .. }
                                    | SsaOp::ExternCall { .. }
                                    | SsaOp::Store { .. }
                                    | SsaOp::VecSet { .. }
                                    | SsaOp::MethodCall { .. }
                                    | SsaOp::Trap
                                    | SsaOp::Assert { .. }
                            )
                        });
                    if is_select_vec_backedge {
                        writeln!(body, "  br label %bb{b}, !llvm.loop !11")
                    } else {
                        writeln!(body, "  br label %bb{b}")
                    }
                }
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

    pub(super) fn emit_worker_ssa_fn(&mut self, w: &SsaFn) -> Result<String, String> {
        let (sig, param_regs) = match w.worker_kind {
            Some(SsaWorkerKind::ParFor) => (
                format!(
                    "define internal void @{}(i64 %lo, i64 %hi, ptr %ctx){} {{\nentry:\n",
                    w.name, self.fn_attrs
                ),
                vec!["%lo".to_string(), "%hi".to_string(), "%ctx".to_string()],
            ),
            Some(SsaWorkerKind::ParTask) => (
                format!(
                    "define internal void @{}(ptr %ctx){} {{\nentry:\n",
                    w.name, self.fn_attrs
                ),
                vec!["%ctx".to_string()],
            ),
            None => return Err(format!("expected worker_kind on {}", w.name)),
        };
        let mut ir = sig;
        let body =
            self.emit_full_ssa_body_with_params(&TypeExpr::Unit, &param_regs, true, w, None)?;
        ir.push_str(&body);
        ir.push_str("}\n\n");
        Ok(ir)
    }

    pub(super) fn emit_full_ssa_body(
        &mut self,
        f: &FnDef,
        ssa: &SsaFn,
        debug: Option<&mut debug::Function>,
    ) -> Result<String, String> {
        let param_regs: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("%arg_{}", p.name))
            .collect();
        self.emit_full_ssa_body_with_params(&f.ret_ty, &param_regs, false, ssa, debug)
    }

    fn emit_full_ssa_body_with_params(
        &mut self,
        ret_ty_expr: &TypeExpr,
        param_regs: &[String],
        void_ret: bool,
        ssa: &SsaFn,
        mut debug: Option<&mut debug::Function>,
    ) -> Result<String, String> {
        let mut ir = String::from("  ; SSA full\n");
        let rpo = ssa.compute_rpo();
        let mut values: BTreeMap<ValueId, LlvmVal> = BTreeMap::new();
        let mut bodies: BTreeMap<BlockId, String> = BTreeMap::new();
        let mut emitted_exits: BTreeSet<BlockId> = BTreeSet::new();

        // Pre-hoist all Allocas (including ParFor/Parallel capture arrays) into entry block
        // so loops never grow stack!
        let mut cap_allocas: BTreeMap<ValueId, String> = BTreeMap::new();
        let mut par_task_allocas: BTreeMap<ValueId, (String, String)> = BTreeMap::new();
        for &id in &rpo {
            for inst in &ssa.blocks[id].insts {
                match &inst.op {
                    SsaOp::ExternCall { callee, .. }
                        if self.bare_target.is_some() && callee.starts_with("bare_stack_") =>
                    {
                        let (count, align) = crate::backend::bare::stack(callee)?;
                        let slot = self.tmp();
                        let addr = self.tmp();
                        writeln!(ir,"  {slot} = alloca [{count} x i64], align {align}\n  {addr} = ptrtoint ptr {slot} to i64").unwrap();
                        values.insert(
                            inst.id,
                            LlvmVal {
                                reg: addr,
                                ty: TypeExpr::U64,
                            },
                        );
                    }
                    SsaOp::ParamPtr(index, _) if debug.is_some() => {
                        // Keep the caller's address available even after its argument register is reused.
                        let slot = self.tmp();
                        writeln!(
                            ir,
                            "  {slot} = alloca ptr\n  store ptr {}, ptr {slot}",
                            param_regs[*index]
                        )
                        .unwrap();
                        if let Some(info) = &mut debug {
                            info.declare(self, inst, &slot, &mut ir);
                        }
                    }
                    SsaOp::Alloca(aty) => {
                        let lty = self.llvm_ty(aty);
                        let dst = self.tmp();
                        writeln!(
                            ir,
                            "  {dst} = alloca {lty}, align {}",
                            self.storage_align(aty)
                        )
                        .map_err(|e| e.to_string())?;
                        values.insert(
                            inst.id,
                            LlvmVal {
                                reg: dst,
                                ty: TypeExpr::Named("__slot".into()),
                            },
                        );
                    }
                    SsaOp::ParForCall { captures, .. } if !captures.is_empty() => {
                        let arr = self.tmp();
                        writeln!(ir, "  {arr} = alloca [{} x i64]", captures.len())
                            .map_err(|e| e.to_string())?;
                        cap_allocas.insert(inst.id, arr);
                    }
                    SsaOp::ParallelCall { workers, captures } => {
                        if !captures.is_empty() {
                            let arr = self.tmp();
                            writeln!(ir, "  {arr} = alloca [{} x i64]", captures.len())
                                .map_err(|e| e.to_string())?;
                            cap_allocas.insert(inst.id, arr);
                        }
                        let fn_arr = self.tmp();
                        let ctx_arr = self.tmp();
                        let n = workers.len();
                        writeln!(
                            ir,
                            "  {fn_arr} = alloca [{n} x ptr]\n  {ctx_arr} = alloca [{n} x ptr]"
                        )
                        .map_err(|e| e.to_string())?;
                        par_task_allocas.insert(inst.id, (fn_arr, ctx_arr));
                    }
                    _ => {}
                }
            }
        }
        for &id in &rpo {
            let bb = &ssa.blocks[id];
            let body = bodies.entry(id).or_default();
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
                if matches!(inst.op, SsaOp::Alloca(_)) {
                    if let Some(info) = &mut debug {
                        info.declare(self, inst, &values[&inst.id].reg, body);
                    }
                    continue;
                }
                if self.bare_target.is_some()
                    && matches!(&inst.op,SsaOp::ExternCall{callee,..} if callee.starts_with("bare_stack_"))
                {
                    continue;
                }
                let start = body.len();
                let ty = inst.ty.to_type_expr();
                let out = self.emit_full_ssa_inst(
                    inst,
                    &ty,
                    param_regs,
                    &values,
                    &cap_allocas,
                    &par_task_allocas,
                    body,
                )?;
                if let Some(info) = &mut debug {
                    if info.in_prologue(inst) {
                        ir.push_str(&body[start..]);
                        body.truncate(start);
                    } else {
                        debug::annotate(body, start, info.instruction(inst));
                    }
                }
                values.insert(inst.id, LlvmVal { ty, reg: out });
            }
            let start = body.len();
            let ended_with_trap = bb.insts.last().is_some_and(|i| matches!(i.op, SsaOp::Trap));
            if ended_with_trap {
                writeln!(body, "  unreachable").map_err(|e| e.to_string())?;
            } else {
                match bb.term {
                    Terminator::Jump(b) => {
                        writeln!(body, "  br label %exit{id}\nexit{id}:")
                            .map_err(|e| e.to_string())?;
                        emitted_exits.insert(id);
                        writeln!(body, "  br label %bb{b}").map_err(|e| e.to_string())?;
                    }
                    Terminator::Branch {
                        cond,
                        then_bb,
                        else_bb,
                    } => {
                        let cv = values
                            .get(&cond)
                            .ok_or_else(|| format!("llvm ssa: missing branch cond %v{cond}"))?;
                        writeln!(body, "  br label %exit{id}\nexit{id}:")
                            .map_err(|e| e.to_string())?;
                        emitted_exits.insert(id);
                        writeln!(
                            body,
                            "  br i1 {}, label %bb{then_bb}, label %bb{else_bb}",
                            cv.reg
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    Terminator::Return(vopt) => {
                        if void_ret {
                            writeln!(body, "  ret void").map_err(|e| e.to_string())?;
                        } else {
                            let rlty = self.llvm_ty(ret_ty_expr);
                            if let Some(vid) = vopt {
                                let rv = values
                                    .get(&vid)
                                    .cloned()
                                    .ok_or_else(|| format!("llvm ssa: missing ret %v{vid}"))?;
                                let reg = self.emit_llvm_coerce(&rv, ret_ty_expr, body);
                                writeln!(body, "  ret {rlty} {reg}").map_err(|e| e.to_string())?;
                            } else if rlty == "i64" {
                                writeln!(body, "  ret i64 0").map_err(|e| e.to_string())?;
                            } else if rlty == "i1" {
                                writeln!(body, "  ret i1 false").map_err(|e| e.to_string())?;
                            } else {
                                writeln!(body, "  ret {rlty} zeroinitializer")
                                    .map_err(|e| e.to_string())?;
                            }
                        }
                    }
                    Terminator::Unreachable => {
                        writeln!(body, "  unreachable").map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(info) = &mut debug {
                debug::annotate(body, start, info.terminator(bb));
            }
        }

        let start = ir.len();
        writeln!(ir, "  br label %bb{}", ssa.entry).map_err(|e| e.to_string())?;
        if let Some(info) = &mut debug {
            debug::annotate(&mut ir, start, info.entry());
        }

        for id in rpo {
            writeln!(ir, "bb{id}:").map_err(|e| e.to_string())?;
            for phi in &ssa.blocks[id].phis {
                let pty = self.llvm_ty(&phi.ty.to_type_expr());
                let mut pairs = Vec::new();
                for &(pred, v) in &phi.incoming {
                    if !emitted_exits.contains(&pred) {
                        continue;
                    }
                    let val = values
                        .get(&v)
                        .ok_or_else(|| format!("llvm ssa: missing phi incoming %v{v}"))?;
                    pairs.push(format!("[ {}, %exit{pred} ]", val.reg));
                }
                if !pairs.is_empty() {
                    writeln!(ir, "  %phi{} = phi {pty} {}", phi.id, pairs.join(", "))
                        .map_err(|e| e.to_string())?;
                }
            }
            ir.push_str(bodies.get(&id).map(String::as_str).unwrap_or(""));
        }
        Ok(ir)
    }

    pub(super) fn pack_val_to_i64_words(
        &mut self,
        reg: &str,
        ty: &TypeExpr,
        out: &mut Vec<String>,
        ir: &mut String,
    ) {
        let unwrapped = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner.as_ref(),
            other => other,
        };
        if let TypeExpr::Named(sn) = unwrapped {
            if let Some(sdef) = self.structs.get(sn.as_str()).copied() {
                for (idx, fd) in sdef.fields.iter().enumerate() {
                    let idx = self.records[sn.as_str()].indices[idx];
                    let fv = self.tmp();
                    ir.push_str(&format!(
                        "  {fv} = extractvalue %struct.{sn} {reg}, {idx}\n"
                    ));
                    self.pack_val_to_i64_words(&fv, &fd.ty, out, ir);
                }
                return;
            }
            if self.typestates.contains_key(sn.as_str()) {
                let pw = self.layout.typestate_payload_words(sn);
                let tag = self.tmp();
                ir.push_str(&format!("  {tag} = extractvalue %ts.{sn} {reg}, 0\n"));
                out.push(tag);
                for wi in 0..pw {
                    let w = self.tmp();
                    ir.push_str(&format!("  {w} = extractvalue %ts.{sn} {reg}, 1, {wi}\n"));
                    out.push(w);
                }
                return;
            }
        }
        if let TypeExpr::Typestate(tsn, _) = unwrapped {
            let pw = self.layout.typestate_payload_words(tsn);
            let tag = self.tmp();
            ir.push_str(&format!("  {tag} = extractvalue %ts.{tsn} {reg}, 0\n"));
            out.push(tag);
            for wi in 0..pw {
                let w = self.tmp();
                ir.push_str(&format!("  {w} = extractvalue %ts.{tsn} {reg}, 1, {wi}\n"));
                out.push(w);
            }
            return;
        }
        out.push(self.box_ty_to_i64(reg, unwrapped, ir));
    }

    pub(super) fn unpack_variant_words_to_ty(
        &mut self,
        base_reg: &str,
        typestate: &str,
        word_idx: &mut usize,
        ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let unwrapped = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner.as_ref(),
            other => other,
        };
        if let TypeExpr::Named(sn) = unwrapped {
            if let Some(sdef) = self.structs.get(sn.as_str()).copied() {
                let mut agg = "zeroinitializer".to_string();
                for (idx, fd) in sdef.fields.iter().enumerate() {
                    let idx = self.records[sn.as_str()].indices[idx];
                    let fv =
                        self.unpack_variant_words_to_ty(base_reg, typestate, word_idx, &fd.ty, ir);
                    let flty = self.llvm_ty(&fd.ty);
                    let next = self.tmp();
                    ir.push_str(&format!(
                        "  {next} = insertvalue %struct.{sn} {agg}, {flty} {fv}, {idx}\n"
                    ));
                    agg = next;
                }
                return agg;
            }
            if self.typestates.contains_key(sn.as_str()) {
                let pw = self.layout.typestate_payload_words(sn);
                let tag_idx = *word_idx;
                *word_idx += 1;
                let tag = self.tmp();
                ir.push_str(&format!(
                    "  {tag} = extractvalue %ts.{typestate} {base_reg}, 1, {tag_idx}\n"
                ));
                let mut agg = self.tmp();
                ir.push_str(&format!(
                    "  {agg} = insertvalue %ts.{sn} zeroinitializer, i64 {tag}, 0\n"
                ));
                for wi in 0..pw {
                    let wi_src = *word_idx;
                    *word_idx += 1;
                    let w = self.tmp();
                    let next = self.tmp();
                    ir.push_str(&format!(
                        "  {w} = extractvalue %ts.{typestate} {base_reg}, 1, {wi_src}\n\
                           {next} = insertvalue %ts.{sn} {agg}, i64 {w}, 1, {wi}\n"
                    ));
                    agg = next;
                }
                return agg;
            }
        }
        if let TypeExpr::Typestate(tsn, _) = unwrapped {
            let pw = self.layout.typestate_payload_words(tsn);
            let tag_idx = *word_idx;
            *word_idx += 1;
            let tag = self.tmp();
            ir.push_str(&format!(
                "  {tag} = extractvalue %ts.{typestate} {base_reg}, 1, {tag_idx}\n"
            ));
            let mut agg = self.tmp();
            ir.push_str(&format!(
                "  {agg} = insertvalue %ts.{tsn} zeroinitializer, i64 {tag}, 0\n"
            ));
            for wi in 0..pw {
                let wi_src = *word_idx;
                *word_idx += 1;
                let w = self.tmp();
                let next = self.tmp();
                ir.push_str(&format!(
                    "  {w} = extractvalue %ts.{typestate} {base_reg}, 1, {wi_src}\n\
                       {next} = insertvalue %ts.{tsn} {agg}, i64 {w}, 1, {wi}\n"
                ));
                agg = next;
            }
            return agg;
        }
        let wi = *word_idx;
        *word_idx += 1;
        let raw = self.tmp();
        ir.push_str(&format!(
            "  {raw} = extractvalue %ts.{typestate} {base_reg}, 1, {wi}\n"
        ));
        self.unbox_i64_to_ty(&raw, unwrapped, ir)
    }

    pub(super) fn emit_llvm_coerce(
        &mut self,
        val: &LlvmVal,
        target_ty: &TypeExpr,
        ir: &mut String,
    ) -> String {
        let from_lty = self.llvm_ty(&val.ty);
        let to_lty = self.llvm_ty(target_ty);
        if from_lty == to_lty {
            return val.reg.clone();
        }
        match (from_lty.as_str(), to_lty.as_str()) {
            ("i1", "i64") => {
                let t = self.tmp();
                ir.push_str(&format!("  {t} = zext i1 {} to i64\n", val.reg));
                t
            }
            ("i64", "i1") => {
                let t = self.tmp();
                ir.push_str(&format!("  {t} = icmp ne i64 {}, 0\n", val.reg));
                t
            }
            ("i64", "ptr") => {
                if val.reg == "0" {
                    "null".into()
                } else {
                    let t = self.tmp();
                    ir.push_str(&format!("  {t} = inttoptr i64 {} to ptr\n", val.reg));
                    t
                }
            }
            ("ptr", "i64") => {
                let t = self.tmp();
                ir.push_str(&format!("  {t} = ptrtoint ptr {} to i64\n", val.reg));
                t
            }
            ("i64", "double") => {
                let t = self.tmp();
                let cvt = if val.ty == TypeExpr::I64 {
                    "sitofp"
                } else {
                    "uitofp"
                };
                ir.push_str(&format!("  {t} = {cvt} i64 {} to double\n", val.reg));
                t
            }
            ("double", "i64") => {
                let t = self.tmp();
                let cvt = if *target_ty == TypeExpr::I64 {
                    "fptosi"
                } else {
                    "fptoui"
                };
                ir.push_str(&format!("  {t} = {cvt} double {} to i64\n", val.reg));
                t
            }
            ("i64", _) if val.reg == "0" => "zeroinitializer".into(),
            _ => val.reg.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_full_ssa_inst(
        &mut self,
        inst: &crate::ssa::SsaInst,
        ty: &TypeExpr,
        param_regs: &[String],
        values: &BTreeMap<ValueId, LlvmVal>,
        cap_allocas: &BTreeMap<ValueId, String>,
        par_task_allocas: &BTreeMap<ValueId, (String, String)>,
        ir: &mut String,
    ) -> Result<String, String> {
        let get = |id: &ValueId| -> Result<LlvmVal, String> {
            values
                .get(id)
                .cloned()
                .ok_or_else(|| format!("llvm ssa: missing value %v{id}"))
        };
        match &inst.op {
            SsaOp::Param(i, _) | SsaOp::ParamPtr(i, _) => param_regs
                .get(*i)
                .cloned()
                .ok_or_else(|| format!("llvm ssa: missing param #{i}")),
            SsaOp::ConstInt(x) => Ok(x.to_string()),
            SsaOp::ConstFloat(x) => Ok(format!("0x{:016X}", x.to_bits())),
            SsaOp::ConstBool(x) => Ok(x.to_string()),
            SsaOp::ConstStr(s) => Ok(self.intern_str(s)),
            SsaOp::ConstUnit => Ok("0".into()),
            SsaOp::FnAddr(name) => Ok(format!("@axiom_fn_{name}")),
            SsaOp::Copy(v) => Ok(get(v)?.reg),
            SsaOp::Load { ptr, ty: lty_expr } => {
                let p = get(ptr)?;
                let lty = self.llvm_ty(lty_expr);
                let out = self.tmp();
                let suffix = if self.has_packed { ", align 1" } else { "" };
                ir.push_str(&format!("  {out} = load {lty}, ptr {}{suffix}\n", p.reg));
                Ok(out)
            }
            SsaOp::Store { ptr, val } => {
                let p = get(ptr)?;
                let v = get(val)?;
                let lty = self.llvm_ty(&v.ty);
                let suffix = if self.has_packed { ", align 1" } else { "" };
                ir.push_str(&format!("  store {lty} {}, ptr {}{suffix}\n", v.reg, p.reg));
                Ok("0".into())
            }
            SsaOp::FieldAddr {
                ptr,
                struct_name,
                field_idx,
                ..
            } => {
                let field_idx = self.records[struct_name.as_str()].indices[*field_idx];
                let p = get(ptr)?;
                let gep = self.tmp();
                ir.push_str(&format!(
                    "  {gep} = getelementptr inbounds %struct.{struct_name}, ptr {}, i32 0, i32 {field_idx}\n",
                    p.reg
                ));
                Ok(gep)
            }
            SsaOp::StructInit { name, fields } => {
                let sdef = self.structs[name.as_str()];
                let mut agg = "undef".to_string();
                for (idx, (fdef, fvid)) in sdef.fields.iter().zip(fields.iter()).enumerate() {
                    let idx = self.records[name.as_str()].indices[idx];
                    let fv = get(fvid)?;
                    let flty = self.llvm_ty(&fdef.ty);
                    let freg = self.emit_llvm_coerce(&fv, &fdef.ty, ir);
                    let next = self.tmp();
                    ir.push_str(&format!(
                        "  {next} = insertvalue %struct.{name} {agg}, {flty} {freg}, {idx}\n"
                    ));
                    agg = next;
                }
                Ok(agg)
            }
            SsaOp::FieldGet {
                base,
                struct_name,
                field_idx,
            } => {
                let field_idx = self.records[struct_name.as_str()].indices[*field_idx];
                let b = get(base)?;
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {out} = extractvalue %struct.{struct_name} {}, {field_idx}\n",
                    b.reg
                ));
                Ok(out)
            }
            SsaOp::VariantInit {
                typestate,
                variant_idx,
                fields,
            } => {
                let ts = self.typestates[typestate.as_str()];
                let vdef = &ts.variants[*variant_idx];
                let init = self.tmp();
                ir.push_str(&format!(
                    "  {init} = insertvalue %ts.{typestate} zeroinitializer, i64 {variant_idx}, 0\n"
                ));
                let mut agg = init;
                let mut word_idx = 0usize;
                for (fdef, fvid) in vdef.fields.iter().zip(fields.iter()) {
                    let fv = get(fvid)?;
                    let coerced = self.emit_llvm_coerce(&fv, &fdef.ty, ir);
                    let mut packed = Vec::new();
                    self.pack_val_to_i64_words(&coerced, &fdef.ty, &mut packed, ir);
                    for w in packed {
                        let next = self.tmp();
                        ir.push_str(&format!(
                            "  {next} = insertvalue %ts.{typestate} {agg}, i64 {w}, 1, {word_idx}\n"
                        ));
                        agg = next;
                        word_idx += 1;
                    }
                }
                Ok(agg)
            }
            SsaOp::VariantTag { base, typestate } => {
                let b = get(base)?;
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {out} = extractvalue %ts.{typestate} {}, 0\n",
                    b.reg
                ));
                Ok(out)
            }
            SsaOp::VariantField {
                base,
                typestate,
                variant_idx,
                field_idx,
                field_ty,
            } => {
                let b = get(base)?;
                let ts = self.typestates[typestate.as_str()];
                let vdef = &ts.variants[*variant_idx];
                let mut word_idx: usize = vdef.fields[..*field_idx]
                    .iter()
                    .map(|fd| self.layout.type_expr_word_width(&fd.ty))
                    .sum();
                Ok(self.unpack_variant_words_to_ty(&b.reg, typestate, &mut word_idx, field_ty, ir))
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let l = get(lhs)?;
                let r = get(rhs)?;
                Ok(self.emit_binary_values(op, l, r, ir)?.reg)
            }
            SsaOp::UnaryOp { op, val } => {
                let v = get(val)?;
                let out = self.tmp();
                match op {
                    UnaryOp::Not => ir.push_str(&format!("  {out} = xor i1 {}, true\n", v.reg)),
                    UnaryOp::Neg if v.ty == TypeExpr::F64 => {
                        ir.push_str(&format!("  {out} = fneg double {}\n", v.reg))
                    }
                    UnaryOp::Neg => ir.push_str(&format!("  {out} = sub i64 0, {}\n", v.reg)),
                }
                Ok(out)
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                let c = get(cond)?;
                let t = get(then_val)?;
                let e = get(else_val)?;
                let c_i1 = self.emit_llvm_coerce(&c, &TypeExpr::Bool, ir);
                let dst_ty = inst.ty.to_type_expr();
                let t_reg = self.emit_llvm_coerce(&t, &dst_ty, ir);
                let e_reg = self.emit_llvm_coerce(&e, &dst_ty, ir);
                let lty = self.llvm_ty(&dst_ty);
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {out} = select i1 {c_i1}, {lty} {t_reg}, {lty} {e_reg}\n"
                ));
                Ok(out)
            }
            SsaOp::IntToBool(v) => {
                let x = get(v)?;
                let word = self.box_ty_to_i64(&x.reg, &x.ty, ir);
                let out = self.tmp();
                ir.push_str(&format!("  {out} = icmp ne i64 {word}, 0\n"));
                Ok(out)
            }
            SsaOp::ByteToBool(v) => {
                let x = get(v)?;
                Ok(x.reg)
            }
            SsaOp::BoxI64(v) => {
                let x = get(v)?;
                Ok(self.box_ty_to_i64(&x.reg, &x.ty, ir))
            }
            SsaOp::UnboxI64 { val, to_ty } => {
                let x = get(val)?;
                Ok(self.unbox_i64_to_ty(&x.reg, to_ty, ir))
            }
            SsaOp::Coerce { val, to_ty } => {
                let x = get(val)?;
                Ok(self.emit_llvm_coerce(&x, to_ty, ir))
            }
            SsaOp::ExternCall {
                callee,
                args,
                ret_ty,
                c_signature,
            } => {
                if let Some(target) = self.bare_target {
                    if callee == "bare_naked" {
                        return Err("bare_naked must be the sole statement of a function".into());
                    }
                    if matches!(callee.as_str(), "bare_asm" | "bare_asm_in" | "bare_asm_out") {
                        let literal = |i: usize, what: &str| {
                            args.get(i)
                                .and_then(|id| values.get(id))
                                .and_then(|v| v.reg.strip_prefix("@.str."))
                                .and_then(|s| s.parse::<usize>().ok())
                                .and_then(|i| self.str_lits.get(i))
                                .ok_or_else(|| format!("{callee} requires literal {what}"))
                        };
                        let code = literal(0, "assembly")?;
                        let output = callee == "bare_asm_out";
                        let (escaped, constraints, inputs) = if callee == "bare_asm" {
                            (
                                crate::backend::bare::assembly(code)?,
                                "~{memory},~{cc}".into(),
                                &args[1..],
                            )
                        } else {
                            let spec = literal(1, "constraints")?;
                            let constraints = crate::backend::bare::assembly::constraints(
                                target,
                                code,
                                spec,
                                output,
                                args.len() - 2,
                            )
                            .map_err(|e| format!("{callee}: {e}"))?;
                            (llvm_escape_bytes(code.as_bytes()), constraints, &args[2..])
                        };
                        let mut operands = Vec::new();
                        for id in inputs {
                            operands.push(format!("i64 {}", get(id)?.reg));
                        }
                        let operands = operands.join(", ");
                        let (result, call) = if output {
                            let out = self.tmp();
                            let call = format!("{out} = call i64");
                            (out, call)
                        } else {
                            ("0".into(), "call void".into())
                        };
                        writeln!(
                            ir,
                            "  {call} asm sideeffect \"{escaped}\", \"{constraints}\"({operands})"
                        )
                        .unwrap();
                        return Ok(result);
                    }
                }
                let mut operands = Vec::with_capacity(args.len());
                for (a, &c) in args.iter().zip(&c_signature.params) {
                    let v = get(a)?;
                    let reg = self.value_to_c(&v, c, ir);
                    operands.push(format!("{} {reg}", self.c_param(c, &v.ty)));
                }
                let operands = operands.join(", ");
                // LLVM knows the functions of libc, and may replace a call that C leaves undefined.
                let result = self.c_result(c_signature.ret, ret_ty);
                let call = format!("call {result} @{callee}({operands}) nobuiltin\n");
                if *ret_ty == TypeExpr::Unit {
                    ir.push_str(&format!("  {call}"));
                    Ok("0".into())
                } else {
                    let out = self.tmp();
                    ir.push_str(&format!("  {out} = {call}"));
                    Ok(self.value_from_c(out, c_signature.ret, ir))
                }
            }
            SsaOp::Call { callee, args, .. } => {
                let def = self
                    .fns
                    .get(callee.as_str())
                    .copied()
                    .ok_or_else(|| format!("llvm ssa: unknown fn '{callee}'"))?;
                let mut operands = Vec::with_capacity(args.len());
                for ((mode, a), p) in args.iter().zip(def.params.iter()) {
                    let v = get(a)?;
                    if *mode == ParamMode::Mut || p.mode == ParamMode::Mut {
                        operands.push(format!("ptr {}", v.reg));
                    } else {
                        let reg = self.emit_llvm_coerce(&v, &p.ty, ir);
                        operands.push(format!("{} {reg}", self.llvm_ty(&p.ty)));
                    }
                }
                let rlty = self.llvm_ty(&def.ret_ty);
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {out} = call {rlty} @axiom_fn_{callee}({})\n",
                    operands.join(", ")
                ));
                Ok(out)
            }
            SsaOp::RuntimeCall { callee, args } => {
                // Packed `Vec<u8>` (1B/elem) and `Vec<f32>` (4B/elem) accesses are inline so that
                // LLVM -O3 auto-vectorizes at 16×u8 / 4×f32 per NEON lane.
                match (callee.as_str(), args.as_slice()) {
                    ("axiom_vec_u8_len" | "axiom_vec_f32_len", [(_, vh)]) => {
                        let v = get(vh)?;
                        return Ok(self.emit_inline_vec_len(&v.reg, ir));
                    }
                    ("axiom_vec_u8_push", [(_, vh), (_, val)]) => {
                        let v = get(vh)?;
                        let vv = get(val)?;
                        self.emit_inline_vec_u8_push(&v.reg, &vv.reg, ir);
                        return Ok("0".into());
                    }
                    ("axiom_vec_f32_push", [(_, vh), (_, val)]) => {
                        let v = get(vh)?;
                        let vv = get(val)?;
                        self.emit_inline_vec_f32_push(&v.reg, &vv.reg, ir);
                        return Ok("0".into());
                    }
                    ("axiom_vec_u8_get" | "axiom_vec_u8_get_unchecked", [(_, vh), (_, idx)]) => {
                        let v = get(vh)?;
                        let iv = get(idx)?;
                        if callee == "axiom_vec_u8_get" {
                            let report = format!("i64 @{callee}(ptr {}, i64 {})", v.reg, iv.reg);
                            self.emit_packed_bounds_check(&v.reg, &iv.reg, &report, ir);
                        }
                        let dp = self.tmp();
                        let ep = self.tmp();
                        let byte_val = self.tmp();
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {dp} = load ptr, ptr {}, !tbaa !9\n\
                             \x20 {ep} = getelementptr inbounds i8, ptr {dp}, i64 {}\n\
                             \x20 {byte_val} = load i8, ptr {ep}, !tbaa !10\n\
                             \x20 {out} = zext i8 {byte_val} to i64\n",
                            v.reg, iv.reg
                        ));
                        return Ok(out);
                    }
                    (
                        "axiom_vec_u8_set" | "axiom_vec_u8_set_unchecked",
                        [(_, vh), (_, idx), (_, val)],
                    ) => {
                        let v = get(vh)?;
                        let iv = get(idx)?;
                        let vv = get(val)?;
                        if callee == "axiom_vec_u8_set" {
                            let report = format!(
                                "void @{callee}(ptr {}, i64 {}, i64 {})",
                                v.reg, iv.reg, vv.reg
                            );
                            self.emit_packed_bounds_check(&v.reg, &iv.reg, &report, ir);
                        }
                        let dp = self.tmp();
                        let ep = self.tmp();
                        let byte_val = self.tmp();
                        ir.push_str(&format!(
                            "  {dp} = load ptr, ptr {}, !tbaa !9\n\
                             \x20 {ep} = getelementptr inbounds i8, ptr {dp}, i64 {}\n\
                             \x20 {byte_val} = trunc i64 {} to i8\n\
                             \x20 store i8 {byte_val}, ptr {ep}, !tbaa !10\n",
                            v.reg, iv.reg, vv.reg
                        ));
                        return Ok("0".into());
                    }
                    ("axiom_vec_f32_get" | "axiom_vec_f32_get_unchecked", [(_, vh), (_, idx)]) => {
                        let v = get(vh)?;
                        let iv = get(idx)?;
                        if callee == "axiom_vec_f32_get" {
                            let report = format!("double @{callee}(ptr {}, i64 {})", v.reg, iv.reg);
                            self.emit_packed_bounds_check(&v.reg, &iv.reg, &report, ir);
                        }
                        let dp = self.tmp();
                        let ep = self.tmp();
                        let fval = self.tmp();
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {dp} = load ptr, ptr {}, !tbaa !9\n\
                             \x20 {ep} = getelementptr inbounds float, ptr {dp}, i64 {}\n\
                             \x20 {fval} = load float, ptr {ep}, !tbaa !10\n\
                             \x20 {out} = fpext float {fval} to double\n",
                            v.reg, iv.reg
                        ));
                        return Ok(out);
                    }
                    (
                        "axiom_vec_f32_set" | "axiom_vec_f32_set_unchecked",
                        [(_, vh), (_, idx), (_, val)],
                    ) => {
                        let v = get(vh)?;
                        let iv = get(idx)?;
                        let vv = get(val)?;
                        if callee == "axiom_vec_f32_set" {
                            let report = format!(
                                "void @{callee}(ptr {}, i64 {}, double {})",
                                v.reg, iv.reg, vv.reg
                            );
                            self.emit_packed_bounds_check(&v.reg, &iv.reg, &report, ir);
                        }
                        let dp = self.tmp();
                        let ep = self.tmp();
                        let fval = self.tmp();
                        ir.push_str(&format!(
                            "  {dp} = load ptr, ptr {}, !tbaa !9\n\
                             \x20 {ep} = getelementptr inbounds float, ptr {dp}, i64 {}\n\
                             \x20 {fval} = fptrunc double {} to float\n\
                             \x20 store float {fval}, ptr {ep}, !tbaa !10\n",
                            v.reg, iv.reg, vv.reg
                        ));
                        return Ok("0".into());
                    }
                    ("axiom_strbuf_push_str", [(_, sb), (_, s_arg)]) => {
                        let sbv = get(sb)?;
                        let sv = get(s_arg)?;
                        if let Some(lit_len) = sv
                            .reg
                            .strip_prefix("@.str.")
                            .and_then(|n| n.parse::<usize>().ok())
                            .and_then(|idx| self.str_lits.get(idx))
                            .map(|s| s.len())
                        {
                            ir.push_str(&format!(
                                "  call void @__ax_strbuf_push_bytes_inline(ptr {}, ptr {}, i64 {lit_len})\n",
                                sbv.reg, sv.reg
                            ));
                            return Ok("0".into());
                        }
                    }
                    ("axiom_strbuf_push_byte", [(_, sb), (_, b)]) => {
                        let sbv = get(sb)?;
                        let bv = get(b)?;
                        ir.push_str(&format!(
                            "  call void @__ax_strbuf_push_byte_inline(ptr {}, i64 {})\n",
                            sbv.reg, bv.reg
                        ));
                        return Ok("0".into());
                    }
                    ("axiom_strbuf_push_u64", [(_, sb), (_, val)]) => {
                        let sbv = get(sb)?;
                        let vv = get(val)?;
                        ir.push_str(&format!(
                            "  call void @__ax_strbuf_push_u64_inline(ptr {}, i64 {})\n",
                            sbv.reg, vv.reg
                        ));
                        return Ok("0".into());
                    }
                    ("axiom_str_parse_u64_at", [(_, s), (_, pos)]) => {
                        let sv = get(s)?;
                        let pv = get(pos)?;
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {out} = call i64 @__ax_str_parse_u64_at_inline(ptr {}, i64 {})\n",
                            sv.reg, pv.reg
                        ));
                        return Ok(out);
                    }
                    ("axiom_str_find_byte", [(_, s), (_, ch), (_, from)]) => {
                        let sv = get(s)?;
                        let cv = get(ch)?;
                        let fv = get(from)?;
                        let out = self.tmp();
                        ir.push_str(&format!(
                            "  {out} = call i64 @__ax_str_find_byte_inline(ptr {}, i64 {}, i64 {})\n",
                            sv.reg, cv.reg, fv.reg
                        ));
                        return Ok(out);
                    }
                    _ => {}
                }
                let mut operands = Vec::with_capacity(args.len());
                for (_, a) in args {
                    let v = get(a)?;
                    operands.push(format!("{} {}", self.llvm_ty(&v.ty), v.reg));
                }
                let args_s = operands.join(", ");
                if *ty == TypeExpr::Unit {
                    ir.push_str(&format!("  call void @{callee}({args_s})\n"));
                    Ok("0".into())
                } else if *ty == TypeExpr::Bool {
                    let b8 = self.tmp();
                    let out = self.tmp();
                    ir.push_str(&format!(
                        "  {b8} = call i8 @{callee}({args_s})\n  {out} = icmp ne i8 {b8}, 0\n"
                    ));
                    Ok(out)
                } else {
                    let rlty = self.llvm_ty(ty);
                    let out = self.tmp();
                    ir.push_str(&format!("  {out} = call {rlty} @{callee}({args_s})\n"));
                    Ok(out)
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                let vh = get(vec_val)?;
                let iv = get(idx)?;
                Ok(self.emit_inline_vec_get(&vh.reg, &iv.reg, *unchecked, ir))
            }
            SsaOp::VecSet {
                vec_val,
                idx,
                val,
                unchecked,
                ..
            } => {
                let vh = get(vec_val)?;
                let iv = get(idx)?;
                let vv = get(val)?;
                let vreg = if vv.ty == TypeExpr::F64 {
                    let bc = self.tmp();
                    ir.push_str(&format!("  {bc} = bitcast double {} to i64\n", vv.reg));
                    bc
                } else {
                    vv.reg.clone()
                };
                self.emit_inline_vec_set(&vh.reg, &iv.reg, &vreg, *unchecked, ir);
                Ok("0".into())
            }
            SsaOp::VecLen { vec_val, .. } => {
                let vh = get(vec_val)?;
                Ok(self.emit_inline_vec_len(&vh.reg, ir))
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push" => {
                let vh = get(rv)?;
                let av = get(&args[0].1)?;
                self.emit_inline_vec_push(&vh.reg, &av.reg, ir);
                Ok("0".into())
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push_unchecked" => {
                let vh = get(rv)?;
                let av = get(&args[0].1)?;
                self.emit_inline_vec_push_unchecked(&vh.reg, &av.reg, ir);
                Ok("0".into())
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "__set_len" => {
                let vh = get(rv)?;
                let nv = get(&args[0].1)?;
                self.emit_inline_vec_set_len(&vh.reg, &nv.reg, ir);
                Ok("0".into())
            }
            SsaOp::Print { args } => {
                for a in args {
                    let v = get(a)?;
                    let (part, arg) = match v.ty {
                        TypeExpr::Str => ("str", format!("ptr {}", v.reg)),
                        TypeExpr::F64 => ("f64", format!("double {}", v.reg)),
                        TypeExpr::I64 => ("i64", format!("i64 {}", v.reg)),
                        TypeExpr::U64 => ("u64", format!("i64 {}", v.reg)),
                        TypeExpr::Bool => {
                            let ext = self.tmp();
                            ir.push_str(&format!("  {ext} = zext i1 {} to i64\n", v.reg));
                            ("bool", format!("i64 {ext}"))
                        }
                        _ => return Err(format!("llvm ssa: `{}` has no text", v.ty.display())),
                    };
                    ir.push_str(&format!("  call void @axiom_console_{part}({arg})\n"));
                }
                ir.push_str("  call void @axiom_console_end_stdio()\n");
                Ok("0".into())
            }
            SsaOp::Assert { cond, fault } => {
                self.emit_assert(&get(cond)?.reg, *fault, ir);
                Ok("0".into())
            }
            SsaOp::Trap => {
                ir.push_str(&format!(
                    "  call void @axiom_fault(i32 {})\n",
                    Fault::Declared as u8
                ));
                Ok("0".into())
            }
            SsaOp::GlobalClockNow => {
                let out = self.tmp();
                ir.push_str(&format!("  {out} = call i64 @axiom_clock_now()\n"));
                Ok(out)
            }
            SsaOp::GlobalRandNext => {
                let out = self.tmp();
                ir.push_str(&format!("  {out} = call i64 @axiom_rand_next_u64()\n"));
                Ok(out)
            }
            SsaOp::GlobalAuditRecord => {
                let out = self.tmp();
                ir.push_str(&format!("  {out} = call i64 @__axiom_audit_next()\n"));
                Ok(out)
            }
            SsaOp::CtxLoad {
                ctx_ptr,
                idx,
                ty: cty,
            } => {
                let cp = get(ctx_ptr)?;
                let gep = self.tmp();
                let raw = self.tmp();
                ir.push_str(&format!(
                    "  {gep} = getelementptr i64, ptr {}, i64 {idx}\n  {raw} = load i64, ptr {gep}\n",
                    cp.reg
                ));
                Ok(self.unbox_i64_to_ty(&raw, cty, ir))
            }
            SsaOp::ParForCall {
                start,
                end,
                worker,
                captures,
            } => {
                let sv = get(start)?;
                let ev = get(end)?;
                let ctx_ptr = self.emit_stack_captures(
                    captures,
                    cap_allocas.get(&inst.id).map(String::as_str),
                    values,
                    ir,
                )?;
                ir.push_str(&format!(
                    "  call void @axiom_ws_parallel_for(i64 {}, i64 {}, ptr @{worker}, ptr {ctx_ptr})\n",
                    sv.reg, ev.reg
                ));
                Ok("0".into())
            }
            SsaOp::ParallelCall { workers, captures } => {
                let ctx_ptr = self.emit_stack_captures(
                    captures,
                    cap_allocas.get(&inst.id).map(String::as_str),
                    values,
                    ir,
                )?;
                let n = workers.len();
                let (fn_arr, ctx_arr) = par_task_allocas[&inst.id].clone();
                for (bi, wname) in workers.iter().enumerate() {
                    let fgep = self.tmp();
                    let cgep = self.tmp();
                    ir.push_str(&format!(
                        "  {fgep} = getelementptr [{n} x ptr], ptr {fn_arr}, i64 0, i64 {bi}\n\
                           store ptr @{wname}, ptr {fgep}\n\
                           {cgep} = getelementptr [{n} x ptr], ptr {ctx_arr}, i64 0, i64 {bi}\n\
                           store ptr {ctx_ptr}, ptr {cgep}\n"
                    ));
                }
                ir.push_str(&format!(
                    "  call void @axiom_ws_parallel_tasks(i64 {n}, ptr {fn_arr}, ptr {ctx_arr})\n"
                ));
                Ok("0".into())
            }
            SsaOp::TableOp(top) => self.emit_table_op(top, values, ir),
            other => Err(format!("llvm ssa: unsupported op {:?}", other)),
        }
    }

    fn emit_stack_captures(
        &mut self,
        captures: &[ValueId],
        prealloc: Option<&str>,
        values: &BTreeMap<ValueId, LlvmVal>,
        ir: &mut String,
    ) -> Result<String, String> {
        if captures.is_empty() {
            return Ok("null".into());
        }
        let n = captures.len();
        let arr = match prealloc {
            Some(r) => r.to_string(),
            None => {
                let t = self.tmp();
                ir.push_str(&format!("  {t} = alloca [{n} x i64]\n"));
                t
            }
        };
        for (idx, cid) in captures.iter().enumerate() {
            let cv = values
                .get(cid)
                .cloned()
                .ok_or_else(|| format!("llvm ssa: missing capture %v{cid}"))?;
            let boxed = self.box_ty_to_i64(&cv.reg, &cv.ty, ir);
            let gep = self.tmp();
            ir.push_str(&format!(
                "  {gep} = getelementptr [{n} x i64], ptr {arr}, i64 0, i64 {idx}\n\
                   store i64 {boxed}, ptr {gep}\n"
            ));
        }
        Ok(arr)
    }

    /// The address of `table[key].field`.
    fn emit_table_cell(
        &mut self,
        table: &str,
        field: &str,
        cell_ty: &str,
        key: &str,
        ir: &mut String,
    ) -> String {
        let len = self.tmp();
        let outside = self.tmp();
        ir.push_str(&format!(
            "  {len} = load i64, ptr @tbl_{table}_len\n\
             \x20 {outside} = icmp uge i64 {key}, {len}\n"
        ));
        self.emit_integer_guard(&outside, Fault::Row, ir);
        let column = self.tmp();
        let cell = self.tmp();
        ir.push_str(&format!(
            "  {column} = load ptr, ptr @tbl_{table}_col_{field}\n\
             \x20 {cell} = getelementptr inbounds {cell_ty}, ptr {column}, i64 {key}\n"
        ));
        cell
    }

    fn emit_table_op(
        &mut self,
        top: &SsaTableOp,
        values: &BTreeMap<ValueId, LlvmVal>,
        ir: &mut String,
    ) -> Result<String, String> {
        let get = |id: &ValueId| -> Result<LlvmVal, String> {
            values
                .get(id)
                .cloned()
                .ok_or_else(|| format!("llvm ssa: missing value %v{id}"))
        };
        match top {
            SsaTableOp::Load {
                table,
                key,
                field,
                ty,
            } => {
                let kv = get(key)?;
                let lty = self.llvm_ty(ty);
                let load_ty = self.column_storage(ty);
                let cell = self.emit_table_cell(table, field, &load_ty, &kv.reg, ir);
                let raw = self.tmp();
                ir.push_str(&format!("  {raw} = load {load_ty}, ptr {cell}\n"));
                if lty == "i1" {
                    let b = self.tmp();
                    ir.push_str(&format!("  {b} = trunc i64 {raw} to i1\n"));
                    Ok(b)
                } else {
                    Ok(raw)
                }
            }
            SsaTableOp::Store {
                table,
                key,
                field,
                val,
                ty,
            } => {
                let kv = get(key)?;
                let vv = get(val)?;
                let lty = self.llvm_ty(ty);
                let store_ty = self.column_storage(ty);
                let vreg = if lty == "i1" {
                    let ext = self.tmp();
                    ir.push_str(&format!("  {ext} = zext i1 {} to i64\n", vv.reg));
                    ext
                } else {
                    self.emit_llvm_coerce(&vv, ty, ir)
                };
                let cell = self.emit_table_cell(table, field, &store_ty, &kv.reg, ir);
                ir.push_str(&format!("  store {store_ty} {vreg}, ptr {cell}\n"));
                Ok("0".into())
            }
            SsaTableOp::Insert { table, args } => {
                let tdef = self.tables[table.as_str()];
                let mut ops = Vec::with_capacity(args.len());
                for (a, col) in args.iter().zip(tdef.fields.iter()) {
                    let v = get(a)?;
                    let reg = self.emit_llvm_coerce(&v, &col.ty, ir);
                    ops.push(format!("{} {reg}", self.llvm_ty(&col.ty)));
                }
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {out} = call i64 @__axiom_tbl_{table}_insert({})\n",
                    ops.join(", ")
                ));
                Ok(out)
            }
            SsaTableOp::Len { table } => {
                let out = self.tmp();
                ir.push_str(&format!("  {out} = load i64, ptr @tbl_{table}_len\n"));
                Ok(out)
            }
            SsaTableOp::Clear { table } => {
                ir.push_str(&format!("  store i64 0, ptr @tbl_{table}_len\n"));
                Ok("0".into())
            }
            SsaTableOp::Reserve { table, cap } => {
                let cv = get(cap)?;
                ir.push_str(&format!(
                    "  call void @__axiom_tbl_{table}_reserve(i64 {})\n",
                    cv.reg
                ));
                Ok("0".into())
            }
            SsaTableOp::FillSeq { table, n, start } => {
                let nv = get(n)?;
                let sv = get(start)?;
                ir.push_str(&format!(
                    "  call void @__axiom_tbl_{table}_fill_seq(i64 {}, i64 {})\n",
                    nv.reg, sv.reg
                ));
                Ok("0".into())
            }
            SsaTableOp::Sum { table, col } => {
                let ptr = self.tmp();
                let len = self.tmp();
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {ptr} = load ptr, ptr @tbl_{table}_col_{col}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       {out} = call i64 @axiom_parallel_sum_u64(ptr {ptr}, i64 {len})\n"
                ));
                Ok(out)
            }
            SsaTableOp::AddAll { table, col, delta } => {
                let dv = get(delta)?;
                let ptr = self.tmp();
                let len = self.tmp();
                ir.push_str(&format!(
                    "  {ptr} = load ptr, ptr @tbl_{table}_col_{col}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       call void @axiom_gpu_map_u64(ptr {ptr}, i64 {len}, i64 1, i64 {})\n",
                    dv.reg
                ));
                Ok("0".into())
            }
            SsaTableOp::MapGpu {
                table,
                col,
                mul,
                add,
            } => {
                let mv = get(mul)?;
                let av = get(add)?;
                let ptr = self.tmp();
                let len = self.tmp();
                ir.push_str(&format!(
                    "  {ptr} = load ptr, ptr @tbl_{table}_col_{col}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       call void @axiom_gpu_map_u64(ptr {ptr}, i64 {len}, i64 {}, i64 {})\n",
                    mv.reg, av.reg
                ));
                Ok("0".into())
            }
            SsaTableOp::MapReduceSumGpu {
                table,
                col,
                mul,
                add,
            } => {
                let mv = get(mul)?;
                let av = get(add)?;
                let ptr = self.tmp();
                let len = self.tmp();
                let out = self.tmp();
                ir.push_str(&format!(
                    "  {ptr} = load ptr, ptr @tbl_{table}_col_{col}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       {out} = call i64 @axiom_gpu_map_reduce_sum_u64(ptr {ptr}, i64 {len}, i64 {}, i64 {})\n",
                    mv.reg, av.reg
                ));
                Ok(out)
            }
            SsaTableOp::GpuApply {
                table,
                col,
                gpu_fn,
                extra,
            } => {
                let extra = extra.as_ref().map(get).transpose()?;
                let (kernel, fallback, arg1) =
                    self.emit_gpu_kernel(gpu_fn, table, &[col], extra, ir)?;
                let ptr = self.tmp();
                let len = self.tmp();
                ir.push_str(&format!(
                    "  {ptr} = load ptr, ptr @tbl_{table}_col_{col}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       call void @axiom_gpu_run_custom_msl(ptr {ptr}, i64 {len}, i64 {arg1}, ptr {kernel}, ptr {fallback})\n"
                ));
                Ok("0".into())
            }
            SsaTableOp::GpuApply2 {
                table,
                col_a,
                col_b,
                gpu_fn,
                extra,
            } => {
                let extra = extra.as_ref().map(get).transpose()?;
                let (kernel, fallback, arg1) =
                    self.emit_gpu_kernel(gpu_fn, table, &[col_a, col_b], extra, ir)?;
                let ptr_a = self.tmp();
                let ptr_b = self.tmp();
                let len = self.tmp();
                ir.push_str(&format!(
                    "  {ptr_a} = load ptr, ptr @tbl_{table}_col_{col_a}\n\
                       {ptr_b} = load ptr, ptr @tbl_{table}_col_{col_b}\n\
                       {len} = load i64, ptr @tbl_{table}_len\n\
                       call void @axiom_gpu_run_custom_msl2(ptr {ptr_a}, ptr {ptr_b}, i64 {len}, i64 {arg1}, ptr {kernel}, ptr {fallback})\n"
                ));
                Ok("0".into())
            }
        }
    }

    /// Emit the kernel descriptor and CPU row function of a `@gpu fn` on first use.
    /// Returns both symbols and the scalar argument as a 64-bit slot.
    fn emit_gpu_kernel(
        &mut self,
        gpu_fn: &str,
        table: &str,
        columns: &[&String],
        extra: Option<LlvmVal>,
        ir: &mut String,
    ) -> Result<(String, String, String), String> {
        let f = self
            .fns
            .get(gpu_fn)
            .copied()
            .ok_or_else(|| format!("codegen: unknown @gpu fn '{gpu_fn}'"))?;
        let prefix = crate::backend::codegen_metal::kernel_prefix(columns.len());
        let kernel = format!("@__{prefix}{}", f.name);
        // The CPU row function also depends on whether each column holds u64 or i64.
        let mut fallback = "@__axiom_cpu_row".to_string();
        let mut column_tys = Vec::new();
        for column in columns {
            let ty = self
                .tables
                .get(table)
                .and_then(|t| t.fields.iter().find(|f| f.name == **column))
                .map_or(TypeExpr::U64, |f| f.ty.clone());
            fallback.push(match self.llvm_ty(&ty).as_str() {
                "i64" if self.is_i64(&ty) => 'i',
                "i64" => 'u',
                _ => 'x',
            });
            column_tys.push(ty);
        }
        fallback.push_str(&format!("_{gpu_fn}"));
        let arg = match (extra, f.params.get(columns.len())) {
            (Some(v), Some(p)) => {
                let reg = self.emit_llvm_coerce(&v, &p.ty, ir);
                self.box_ty_to_i64(&reg, &p.ty, ir)
            }
            _ => "0".into(),
        };
        if self.gpu_symbols.insert(kernel.clone()) {
            let compiled = compile_gpu_fn(f, columns.len())?;
            let name = self.intern_str(&compiled.kernel_name);
            let short = u64::from(compiled.short) << 1;
            let (source, reason, flags) = match &compiled.body {
                GpuKernelBody::Direct(msl) => (self.intern_str(msl), "null".into(), short),
                GpuKernelBody::Checked(msl) => (self.intern_str(msl), "null".into(), short | 1),
                GpuKernelBody::CpuOnly(reason) => ("null".into(), self.intern_str(reason), short),
            };
            self.extra_fn_ir.push_str(&format!(
                "{kernel} = private constant {{ ptr, ptr, ptr, i64 }} {{ ptr {name}, ptr {source}, ptr {reason}, i64 {flags} }}\n"
            ));
            if !matches!(compiled.body, GpuKernelBody::CpuOnly(_)) {
                self.metal_kernels.push(compiled.kernel_name);
            }
        }
        if !self.gpu_symbols.insert(fallback.clone()) {
            return Ok((kernel, fallback, arg));
        }

        // Columns hold 64-bit slots, but bool and f64 functions use other
        // registers and widths, so the runtime cannot call them directly.
        // An integer column converts to and from f64 by value, not by bits.
        let mut body = String::new();
        let mut args = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let lty = self.llvm_ty(&p.ty);
            if p.mode == ParamMode::Mut || lty.starts_with('%') {
                return Err(format!(
                    "@gpu fn `{gpu_fn}` parameter `{}` must be a scalar value",
                    p.name
                ));
            }
            let slot = format!("%slot{i}");
            let reg = match column_tys.get(i) {
                Some(ty) if lty == "double" && self.llvm_ty(ty) == "i64" => {
                    let val = LlvmVal {
                        reg: slot,
                        ty: ty.clone(),
                    };
                    self.emit_llvm_coerce(&val, &p.ty, &mut body)
                }
                _ => self.unbox_i64_to_ty(&slot, &p.ty, &mut body),
            };
            args.push(format!("{lty} {reg}"));
        }
        let ret = self.llvm_ty(&f.ret_ty);
        if ret.starts_with('%') {
            return Err(format!("@gpu fn `{gpu_fn}` must return a scalar value"));
        }
        body.push_str(&format!(
            "  %result = call {ret} @axiom_fn_{gpu_fn}({})\n",
            args.join(", ")
        ));
        let result = if ret == "double" && self.llvm_ty(&column_tys[0]) == "i64" {
            // The plain conversions are undefined outside the integer range.
            let sign = if self.is_i64(&column_tys[0]) {
                "s"
            } else {
                "u"
            };
            body.push_str(&format!(
                "  %stored = call i64 @llvm.fpto{sign}i.sat.i64.f64(double %result)\n"
            ));
            "%stored".into()
        } else {
            self.box_ty_to_i64("%result", &f.ret_ty, &mut body)
        };
        let slots: Vec<_> = (0..=columns.len())
            .map(|i| format!("i64 %slot{i}"))
            .collect();
        self.extra_fn_ir.push_str(&format!(
            "define internal i64 {fallback}({}) {{\n{body}  ret i64 {result}\n}}\n\n",
            slots.join(", ")
        ));
        Ok((kernel, fallback, arg))
    }
}
