use super::*;

impl LlvmCodegen {
    pub(super) fn emit_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut BTreeMap<String, LocalSlot>,
        ir: &mut String,
    ) -> Result<bool, String> {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let mut v = self.emit_expr(value, env, ir)?;
                if let Some(ann) = ty {
                    v = self.coerce_val(v, ann, ir);
                }
                let lty = self.llvm_ty(&v.ty);
                let slot = self.tmp();
                ir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                ir.push_str(&format!("  store {} {}, ptr {}\n", lty, v.reg, slot));
                if v.ty == TypeExpr::U64 && self.expr_is_strictly_lt_u64_max(value) {
                    self.strictly_lt_max.insert(name.clone());
                } else {
                    self.strictly_lt_max.remove(name);
                }
                env.insert(
                    name.clone(),
                    LocalSlot {
                        ptr_reg: slot,
                        ty: v.ty,
                    },
                );
                Ok(false)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs = self.emit_expr(value, env, ir)?;
                match target {
                    LValue::Var(vname, _) => {
                        let slot = env
                            .get(vname)
                            .cloned()
                            .ok_or_else(|| format!("codegen: unknown var '{}'", vname))?;
                        let lty = self.llvm_ty(&slot.ty);
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &slot.ty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!(
                                "  {} = load {}, ptr {}\n",
                                cur, lty, slot.ptr_reg
                            ));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &slot.ty, ir)
                        };
                        ir.push_str(&format!(
                            "  store {} {}, ptr {}\n",
                            lty, new_reg, slot.ptr_reg
                        ));
                        self.invalidate_var_guards(vname);
                        if *op == AssignOp::Assign
                            && slot.ty == TypeExpr::U64
                            && self.expr_is_strictly_lt_u64_max(value)
                        {
                            self.strictly_lt_max.insert(vname.clone());
                        }
                    }
                    LValue::Field { base, field, .. } => {
                        let slot = env
                            .get(base)
                            .cloned()
                            .ok_or_else(|| format!("codegen: unknown struct var '{}'", base))?;
                        let sname = match &slot.ty {
                            TypeExpr::Named(n) => n.clone(),
                            _ => return Err(format!("codegen: '{}' is not a struct", base)),
                        };
                        let sdef = self.structs[&sname].clone();
                        let fidx = sdef
                            .fields
                            .iter()
                            .position(|f| &f.name == field)
                            .ok_or_else(|| format!("missing field {}.{}", sname, field))?;
                        let fty = sdef.fields[fidx].ty.clone();
                        let flty = self.llvm_ty(&fty);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr inbounds %struct.{}, ptr {}, i32 0, i32 {}\n",
                            gep, sname, slot.ptr_reg, fidx
                        ));
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &fty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!("  {} = load {}, ptr {}\n", cur, flty, gep));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &fty, ir)
                        };
                        ir.push_str(&format!("  store {} {}, ptr {}\n", flty, new_reg, gep));
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        let kval = self.emit_expr(key, env, ir)?;
                        let fty = self.tables[table]
                            .fields
                            .iter()
                            .find(|f| &f.name == field)
                            .map(|f| f.ty.clone())
                            .unwrap_or(TypeExpr::U64);
                        let store_ty = if self.llvm_ty(&fty) == "ptr" {
                            "ptr"
                        } else {
                            "i64"
                        };
                        let arr = self.tmp();
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = load ptr, ptr @tbl_{}_col_{}\n",
                            arr, table, field
                        ));
                        ir.push_str(&format!(
                            "  {} = getelementptr inbounds {}, ptr {}, i64 {}\n",
                            gep, store_ty, arr, kval.reg
                        ));
                        let new_reg = if *op == AssignOp::Assign {
                            self.coerce_val(rhs, &fty, ir).reg
                        } else {
                            let cur = self.tmp();
                            ir.push_str(&format!("  {} = load {}, ptr {}\n", cur, store_ty, gep));
                            self.emit_checked_or_proven_arith(*op, &cur, &rhs.reg, &fty, ir)
                        };
                        ir.push_str(&format!("  store {} {}, ptr {}\n", store_ty, new_reg, gep));
                    }
                    LValue::Index { .. } => {
                        return Err("unlowered index assignment in LLVM backend".into());
                    }
                }
                Ok(false)
            }
            Stmt::Return { value, .. } => {
                let rty = self.current_fn_ret.clone();
                let rlty = self.llvm_ty(&rty);
                if let Some(vexpr) = value {
                    let v = self.emit_expr(vexpr, env, ir)?;
                    let c = self.coerce_val(v, &rty, ir);
                    for _ in 0..self.arena_depth {
                        ir.push_str("  call void @axiom_arena_exit()\n");
                    }
                    ir.push_str(&format!("  ret {} {}\n", rlty, c.reg));
                } else {
                    for _ in 0..self.arena_depth {
                        ir.push_str("  call void @axiom_arena_exit()\n");
                    }
                    ir.push_str("  ret i64 0\n");
                }
                Ok(true)
            }
            Stmt::Fail { .. } => {
                ir.push_str("  call void @__axiom_panic_overflow()\n  unreachable\n");
                Ok(true)
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.emit_expr(cond, env, ir)?;
                let l_then = self.lbl("if_then");
                let l_else = self.lbl("if_else");
                let l_end = self.lbl("if_end");

                if else_blk.is_some() {
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                        c.reg, l_then, l_else, l_then
                    ));
                    let saved_guards = (
                        self.lt_pairs.clone(),
                        self.gt_zero_vars.clone(),
                        self.strictly_lt_max.clone(),
                    );
                    self.push_cond_guards(cond, env);
                    let mut then_env = env.clone();
                    let (t_term, _) = self.emit_block(then_blk, &mut then_env, ir)?;
                    if !t_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0.clone();
                    self.gt_zero_vars = saved_guards.1.clone();
                    self.strictly_lt_max = saved_guards.2.clone();
                    ir.push_str(&format!("\n{}:\n", l_else));
                    let mut else_env = env.clone();
                    let (e_term, _) =
                        self.emit_block(else_blk.as_ref().unwrap(), &mut else_env, ir)?;
                    if !e_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0;
                    self.gt_zero_vars = saved_guards.1;
                    self.strictly_lt_max = saved_guards.2;
                    self.invalidate_block_mutations(then_blk);
                    self.invalidate_block_mutations(else_blk.as_ref().unwrap());
                    if t_term && e_term {
                        return Ok(true);
                    }
                    ir.push_str(&format!("\n{}:\n", l_end));
                } else {
                    ir.push_str(&format!(
                        "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                        c.reg, l_then, l_end, l_then
                    ));
                    let saved_guards = (
                        self.lt_pairs.clone(),
                        self.gt_zero_vars.clone(),
                        self.strictly_lt_max.clone(),
                    );
                    self.push_cond_guards(cond, env);
                    let mut then_env = env.clone();
                    let (t_term, _) = self.emit_block(then_blk, &mut then_env, ir)?;
                    if !t_term {
                        ir.push_str(&format!("  br label %{}\n", l_end));
                    }
                    self.lt_pairs = saved_guards.0;
                    self.gt_zero_vars = saved_guards.1;
                    self.strictly_lt_max = saved_guards.2;
                    self.invalidate_block_mutations(then_blk);
                    ir.push_str(&format!("\n{}:\n", l_end));
                }
                Ok(false)
            }
            Stmt::While { cond, body, .. } => {
                // Any var mutated inside the loop cannot keep pre-loop guards across iterations.
                self.invalidate_block_mutations(body);
                let l_cond = self.lbl("while_cond");
                let l_body = self.lbl("while_body");
                let l_end = self.lbl("while_end");
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let c = self.emit_expr(cond, env, ir)?;
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    c.reg, l_body, l_end, l_body
                ));
                let saved_guards = (
                    self.lt_pairs.clone(),
                    self.gt_zero_vars.clone(),
                    self.strictly_lt_max.clone(),
                );
                self.push_cond_guards(cond, env);
                let mut body_env = env.clone();
                let (b_term, _) = self.emit_block(body, &mut body_env, ir)?;
                if !b_term {
                    ir.push_str(&format!("  br label %{}\n", l_cond));
                }
                self.lt_pairs = saved_guards.0;
                self.gt_zero_vars = saved_guards.1;
                self.strictly_lt_max = saved_guards.2;
                ir.push_str(&format!("\n{}:\n", l_end));
                Ok(false)
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let sv = self.emit_expr(start, env, ir)?;
                let ev = self.emit_expr(end, env, ir)?;
                let slot = self.tmp();
                ir.push_str(&format!("  {} = alloca i64\n", slot));
                ir.push_str(&format!("  store i64 {}, ptr {}\n", sv.reg, slot));
                let l_cond = self.lbl("for_cond");
                let l_body = self.lbl("for_body");
                let l_end = self.lbl("for_end");
                ir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let cur = self.tmp();
                let cmp = self.tmp();
                ir.push_str(&format!("  {} = load i64, ptr {}\n", cur, slot));
                ir.push_str(&format!("  {} = icmp ult i64 {}, {}\n", cmp, cur, ev.reg));
                ir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    cmp, l_body, l_end, l_body
                ));
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    LocalSlot {
                        ptr_reg: slot.clone(),
                        ty: TypeExpr::U64,
                    },
                );
                let (b_term, _) = self.emit_block(body, &mut body_env, ir)?;
                if !b_term {
                    let cur2 = self.tmp();
                    let next = self.tmp();
                    ir.push_str(&format!("  {} = load i64, ptr {}\n", cur2, slot));
                    // Induction variable guaranteed < end <= u64::MAX -> `add nuw` enables NEON SIMD!
                    ir.push_str(&format!("  {} = add nuw i64 {}, 1\n", next, cur2));
                    ir.push_str(&format!("  store i64 {}, ptr {}\n", next, slot));
                    ir.push_str(&format!("  br label %{}\n", l_cond));
                }
                ir.push_str(&format!("\n{}:\n", l_end));
                Ok(false)
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                // Outline `par_for` body into `@__axiom_parfor_K(i64 %lo, i64 %hi, ptr %ctx)` and
                // dispatch across Apple Silicon GCD / Linux POSIX pthreads via `@axiom_parallel_for`!
                let sv = self.emit_expr(start, env, ir)?;
                let ev = self.emit_expr(end, env, ir)?;

                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if name != var && matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }

                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let arr = self.tmp();
                    ir.push_str(&format!("  {} = alloca [{} x i64]\n", arr, captured.len()));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr [{} x i64], ptr {}, i64 0, i64 {}\n",
                            gep,
                            captured.len(),
                            arr,
                            idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    arr
                };

                self.par_counter += 1;
                let wname = format!("@__axiom_parfor_{}", self.par_counter);
                let mut wir = String::new();
                wir.push_str(&format!(
                    "define internal void {}(i64 %lo, i64 %hi, ptr %ctx) {{\nentry:\n",
                    wname
                ));
                let mut wenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                for (idx, (name, ty, _)) in captured.iter().enumerate() {
                    let gep = self.tmp();
                    let raw = self.tmp();
                    let slot = self.tmp();
                    let lty = self.llvm_ty(ty);
                    wir.push_str(&format!(
                        "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                        gep, idx
                    ));
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                    let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut wir);
                    wir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                    wir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                    wenv.insert(
                        name.clone(),
                        LocalSlot {
                            ptr_reg: slot,
                            ty: ty.clone(),
                        },
                    );
                }

                let islot = self.tmp();
                wir.push_str(&format!("  {} = alloca i64\n", islot));
                wir.push_str(&format!("  store i64 %lo, ptr {}\n", islot));
                let l_cond = self.lbl("pf_cond");
                let l_body = self.lbl("pf_body");
                let l_end = self.lbl("pf_end");
                wir.push_str(&format!("  br label %{}\n\n{}:\n", l_cond, l_cond));
                let cur = self.tmp();
                let cmp = self.tmp();
                wir.push_str(&format!("  {} = load i64, ptr {}\n", cur, islot));
                wir.push_str(&format!("  {} = icmp ult i64 {}, %hi\n", cmp, cur));
                wir.push_str(&format!(
                    "  br i1 {}, label %{}, label %{}\n\n{}:\n",
                    cmp, l_body, l_end, l_body
                ));
                wenv.insert(
                    var.clone(),
                    LocalSlot {
                        ptr_reg: islot.clone(),
                        ty: TypeExpr::U64,
                    },
                );
                let (b_term, _) = self.emit_block(body, &mut wenv, &mut wir)?;
                if !b_term {
                    let cur2 = self.tmp();
                    let next = self.tmp();
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", cur2, islot));
                    wir.push_str(&format!("  {} = add nuw i64 {}, 1\n", next, cur2));
                    wir.push_str(&format!("  store i64 {}, ptr {}\n", next, islot));
                    wir.push_str(&format!("  br label %{}\n", l_cond));
                }
                wir.push_str(&format!("\n{}:\n  ret void\n}}\n\n", l_end));
                self.extra_fn_ir.push_str(&wir);

                ir.push_str(&format!(
                    "  call void @axiom_parallel_for(i64 {}, i64 {}, ptr {}, ptr {})\n",
                    sv.reg, ev.reg, wname, ctx_ptr
                ));
                Ok(false)
            }
            Stmt::Parallel { body, .. } => {
                // Outline disjoint statement branches into concurrent GCD / pthread tasks!
                let can_outline = body.stmts.len() >= 2
                    && body.stmts.len() <= 16
                    && body.stmts.iter().all(|s| {
                        !matches!(
                            s,
                            Stmt::Let { .. }
                                | Stmt::Return { .. }
                                | Stmt::Fail { .. }
                                | Stmt::Assign {
                                    target: LValue::Var(_, _) | LValue::Field { .. },
                                    ..
                                }
                        )
                    });
                if !can_outline {
                    let (term, _) = self.emit_block(body, env, ir)?;
                    return Ok(term);
                }

                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }
                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let arr = self.tmp();
                    ir.push_str(&format!("  {} = alloca [{} x i64]\n", arr, captured.len()));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr [{} x i64], ptr {}, i64 0, i64 {}\n",
                            gep,
                            captured.len(),
                            arr,
                            idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    arr
                };

                let n = body.stmts.len();
                let fn_arr = self.tmp();
                let ctx_arr = self.tmp();
                ir.push_str(&format!("  {} = alloca [{} x ptr]\n", fn_arr, n));
                ir.push_str(&format!("  {} = alloca [{} x ptr]\n", ctx_arr, n));

                for (bi, stmt) in body.stmts.iter().enumerate() {
                    self.par_counter += 1;
                    let tname = format!("@__axiom_partask_{}", self.par_counter);
                    let mut tir = String::new();
                    tir.push_str(&format!(
                        "define internal void {}(ptr %ctx) {{\nentry:\n",
                        tname
                    ));
                    let mut tenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                    for (idx, (name, ty, _)) in captured.iter().enumerate() {
                        let gep = self.tmp();
                        let raw = self.tmp();
                        let slot = self.tmp();
                        let lty = self.llvm_ty(ty);
                        tir.push_str(&format!(
                            "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                            gep, idx
                        ));
                        tir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                        let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut tir);
                        tir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                        tir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                        tenv.insert(
                            name.clone(),
                            LocalSlot {
                                ptr_reg: slot,
                                ty: ty.clone(),
                            },
                        );
                    }
                    let single = Block {
                        stmts: vec![stmt.clone()],
                        tail: None,
                        span: body.span,
                    };
                    let _ = self.emit_block(&single, &mut tenv, &mut tir)?;
                    tir.push_str("  ret void\n}\n\n");
                    self.extra_fn_ir.push_str(&tir);

                    let fgep = self.tmp();
                    let cgep = self.tmp();
                    ir.push_str(&format!(
                        "  {} = getelementptr [{} x ptr], ptr {}, i64 0, i64 {}\n",
                        fgep, n, fn_arr, bi
                    ));
                    ir.push_str(&format!("  store ptr {}, ptr {}\n", tname, fgep));
                    ir.push_str(&format!(
                        "  {} = getelementptr [{} x ptr], ptr {}, i64 0, i64 {}\n",
                        cgep, n, ctx_arr, bi
                    ));
                    ir.push_str(&format!("  store ptr {}, ptr {}\n", ctx_ptr, cgep));
                }

                ir.push_str(&format!(
                    "  call void @axiom_parallel_tasks(i64 {}, ptr {}, ptr {})\n",
                    n, fn_arr, ctx_arr
                ));
                Ok(false)
            }
            Stmt::Spawn { body, .. } => {
                // Outline `spawn { ... }` into heap-captured detached worker `@__axiom_spawn_K(ptr %ctx)`
                let mut captured: Vec<(String, TypeExpr, String)> = Vec::new();
                for (name, slot) in env.iter() {
                    let lty = self.llvm_ty(&slot.ty);
                    if matches!(lty.as_str(), "i64" | "double" | "i1" | "ptr") {
                        captured.push((name.clone(), slot.ty.clone(), slot.ptr_reg.clone()));
                    }
                }
                let ctx_ptr = if captured.is_empty() {
                    "null".to_string()
                } else {
                    let bytes = (captured.len() * 8) as u64;
                    let heap = self.tmp();
                    ir.push_str(&format!("  {} = call ptr @malloc(i64 {})\n", heap, bytes));
                    for (idx, (_, ty, ptr_reg)) in captured.iter().enumerate() {
                        let lty = self.llvm_ty(ty);
                        let raw = self.tmp();
                        ir.push_str(&format!("  {} = load {}, ptr {}\n", raw, lty, ptr_reg));
                        let boxed = self.box_ty_to_i64(&raw, ty, ir);
                        let gep = self.tmp();
                        ir.push_str(&format!(
                            "  {} = getelementptr i64, ptr {}, i64 {}\n",
                            gep, heap, idx
                        ));
                        ir.push_str(&format!("  store i64 {}, ptr {}\n", boxed, gep));
                    }
                    heap
                };
                self.par_counter += 1;
                let wname = format!("@__axiom_spawn_{}", self.par_counter);
                let mut wir = String::new();
                wir.push_str(&format!(
                    "define internal void {}(ptr %ctx) {{\nentry:\n",
                    wname
                ));
                let mut wenv: BTreeMap<String, LocalSlot> = BTreeMap::new();
                for (idx, (name, ty, _)) in captured.iter().enumerate() {
                    let gep = self.tmp();
                    let raw = self.tmp();
                    let slot = self.tmp();
                    let lty = self.llvm_ty(ty);
                    wir.push_str(&format!(
                        "  {} = getelementptr i64, ptr %ctx, i64 {}\n",
                        gep, idx
                    ));
                    wir.push_str(&format!("  {} = load i64, ptr {}\n", raw, gep));
                    let unboxed = self.unbox_i64_to_ty(&raw, ty, &mut wir);
                    wir.push_str(&format!("  {} = alloca {}\n", slot, lty));
                    wir.push_str(&format!("  store {} {}, ptr {}\n", lty, unboxed, slot));
                    wenv.insert(
                        name.clone(),
                        LocalSlot {
                            ptr_reg: slot,
                            ty: ty.clone(),
                        },
                    );
                }
                if !captured.is_empty() {
                    wir.push_str("  call void @free(ptr %ctx)\n");
                }
                let _ = self.emit_block(body, &mut wenv, &mut wir)?;
                wir.push_str("  ret void\n}\n\n");
                self.extra_fn_ir.push_str(&wir);
                ir.push_str(&format!(
                    "  call void @axiom_spawn_task(ptr {}, ptr {})\n",
                    wname, ctx_ptr
                ));
                Ok(false)
            }
            Stmt::ForIn { .. } => Err("unlowered `for-in` in LLVM backend".into()),
            Stmt::Arena { body, .. } => {
                ir.push_str("  call void @axiom_arena_enter()\n");
                self.arena_depth += 1;
                let mut aenv = env.clone();
                let (term, _) = self.emit_block(body, &mut aenv, ir)?;
                self.arena_depth -= 1;
                if !term {
                    ir.push_str("  call void @axiom_arena_exit()\n");
                }
                Ok(term)
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.emit_expr(expr, env, ir)?;
                Ok(false)
            }
        }
    }
}
