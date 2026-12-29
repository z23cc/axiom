use super::*;

impl<'a> Interpreter<'a> {
    pub(super) fn exec_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        match self.exec_stmts(blk, env) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(ControlFlow::Return(*v)),
            flow => flow,
        }
    }

    /// Evaluates a body that native code compiles as its own function (a closure, a handler
    /// arm, a contract, `comptime`). A `return` there leaves that body only.
    pub(super) fn eval_own_body(
        &mut self,
        body: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        match self.eval_expr(body, env, old_env, old_tables) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(*v),
            res => res,
        }
    }

    pub(super) fn exec_stmts(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        for stmt in &blk.stmts {
            self.tick()?;
            match stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    let mut v = self.eval_expr(value, env, None, None)?;
                    if let Some(TypeExpr::Named(n)) = ty {
                        match (n.as_str(), &v) {
                            ("Vec<u8>", Value::VecHandle(vid)) => {
                                let packed: Vec<u8> = self
                                    .world
                                    .vecs
                                    .get(*vid)
                                    .cloned()
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|x| x as u8)
                                    .collect();
                                let uid = self.world.vec_u8s.len();
                                self.world.vec_u8s.push(packed);
                                v = Value::VecU8Handle(uid);
                            }
                            ("Vec<f32>", Value::VecF64Handle(vid)) => {
                                let packed: Vec<f32> = self
                                    .world
                                    .vec_f64s
                                    .get(*vid)
                                    .cloned()
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|x| x as f32)
                                    .collect();
                                let fid = self.world.vec_f32s.len();
                                self.world.vec_f32s.push(packed);
                                v = Value::VecF32Handle(fid);
                            }
                            ("Vec<f32>", Value::VecHandle(vid))
                                if self.world.vecs.get(*vid).is_some_and(|w| w.is_empty()) =>
                            {
                                let fid = self.world.vec_f32s.len();
                                self.world.vec_f32s.push(Vec::new());
                                v = Value::VecF32Handle(fid);
                            }
                            (vn, Value::VecHandle(vid))
                                if vn.starts_with("Vec<")
                                    && vn.ends_with('>')
                                    && vn != "Vec<f64>"
                                    && vn != "Vec<str>"
                                    && vn != "Vec<u8>"
                                    && vn != "Vec<f32>"
                                    && self.world.vecs.get(*vid).is_some_and(|w| w.is_empty()) =>
                            {
                                let sid = self.world.vec_structs.len();
                                self.world.vec_structs.push(Vec::new());
                                v = Value::VecStructHandle(sid);
                            }
                            _ => {}
                        }
                    }
                    if let Some(ty) = ty {
                        v = self.conform(v, ty);
                    }
                    let v_disp = if self.world.trace_enabled {
                        v.display()
                    } else {
                        String::new()
                    };
                    env.insert(name.clone(), v);
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "let",
                            format!("{} = {}", name, v_disp),
                            env,
                        );
                    }
                }
                Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                } => {
                    self.exec_assign(target, *op, value, *span, env)?;
                }
                Stmt::Return { value, .. } => {
                    let v = match value {
                        Some(e) => self.eval_expr(e, env, None, None)?,
                        None => Value::Unit,
                    };
                    return Ok(ControlFlow::Return(v));
                }
                Stmt::Fail {
                    err_name, message, ..
                } => {
                    let m = match message {
                        Some(e) => Some(self.eval_expr(e, env, None, None)?.display()),
                        None => None,
                    };
                    return Err(RuntimeFault::DeclaredFail(err_name.clone(), m));
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    span,
                } => {
                    let c = self.eval_expr(cond, env, None, None)?;
                    let taken = c.as_bool() == Some(true);
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "branch",
                            format!("if ({}) => {}", fmt::format_expr(cond), taken),
                            env,
                        );
                    }
                    if taken {
                        if let ControlFlow::Return(v) = self.exec_block(then_blk, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    } else if let Some(eb) = else_blk {
                        if let ControlFlow::Return(v) = self.exec_block(eb, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::While {
                    cond, body, span, ..
                } => {
                    while self.eval_expr(cond, env, None, None)?.as_bool() == Some(true) {
                        self.tick()?;
                        if self.world.trace_enabled {
                            self.world.record_trace(
                                span.line,
                                "while",
                                format!("loop ({}) => true", fmt::format_expr(cond)),
                                env,
                            );
                        }
                        if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                }
                | Stmt::ParFor {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    let s = self
                        .eval_expr(start, env, None, None)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    let e = self.eval_expr(end, env, None, None)?.as_i128().unwrap_or(0) as u64;
                    for i in s..e {
                        self.tick()?;
                        env.insert(var.clone(), Value::U64(i));
                        let flow = self.exec_block(body, env)?;
                        // `par_for` runs its body in worker functions, so `return` stays there.
                        if let (ControlFlow::Return(v), Stmt::ForRange { .. }) = (flow, stmt) {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    if let ControlFlow::Return(v) = self.exec_for_in(var, iter, body, env)? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                // Tasks run sequentially, in order, so a Tier 2 run can be replayed exactly.
                Stmt::Parallel { body, .. } => {
                    if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::Spawn { body, .. } => {
                    // A `return` ends the task, not the function that started it.
                    let _ = self.exec_block(body, env)?;
                }
                Stmt::Arena { body, .. } => {
                    unsafe { crate::backend::jit_rt::axiom_arena_enter() };
                    let res = self.exec_block(body, env);
                    unsafe { crate::backend::jit_rt::axiom_arena_exit() };
                    if let ControlFlow::Return(v) = res? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::ExprStmt { expr, .. } => {
                    let _ = self.eval_expr(expr, env, None, None)?;
                }
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.eval_expr(tail, env, None, None)?;
            Ok(ControlFlow::Normal(v))
        } else {
            Ok(ControlFlow::Normal(Value::Unit))
        }
    }

    #[inline(never)]
    fn exec_for_in(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        let iv = self.eval_expr(iter, env, None, None)?;
        let items: Vec<Value> = match iv {
            Value::VecHandle(vid) => self
                .world
                .vecs
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::U64)
                .collect(),
            Value::VecF64Handle(vid) => self
                .world
                .vec_f64s
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::F64)
                .collect(),
            Value::VecStrHandle(vid) => self
                .world
                .vec_strs
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::Str)
                .collect(),
            Value::VecU8Handle(vid) => self
                .world
                .vec_u8s
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|b| Value::U64(b as u64))
                .collect(),
            Value::VecF32Handle(vid) => self
                .world
                .vec_f32s
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|x| Value::F64(x as f64))
                .collect(),
            Value::VecStructHandle(vid) => {
                self.world.vec_structs.get(vid).cloned().unwrap_or_default()
            }
            other => {
                return Err(RuntimeFault::RuntimeError(format!(
                    "cannot iterate over {}",
                    other.display()
                )));
            }
        };
        for item in items {
            self.tick()?;
            env.insert(var.to_string(), item);
            if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                return Ok(ControlFlow::Return(v));
            }
        }
        Ok(ControlFlow::Normal(Value::Unit))
    }

    #[inline(never)]
    fn exec_assign(
        &mut self,
        target: &LValue,
        op: AssignOp,
        value: &Expr,
        span: Span,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        let rhs = self.eval_expr(value, env, None, None)?;
        match target {
            LValue::Var(vname, _) => {
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    let old = env.get(vname).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!("unknown var '{}'", vname))
                    })?;
                    apply_assign_op(&old, op, &rhs, vname)?
                };
                let new_v = self.world.reassign(env.get(vname), new_v);
                let v_disp = if self.world.trace_enabled {
                    new_v.display()
                } else {
                    String::new()
                };
                env.insert(vname.clone(), new_v);
                if self.world.trace_enabled {
                    self.world.record_trace(
                        span.line,
                        "assign",
                        format!("{} {} => {}", vname, op.as_str(), v_disp),
                        env,
                    );
                }
            }
            LValue::Field { base, field, .. } => {
                let label = format!("{}.{}", base, field);
                let old_val = match env.get(base) {
                    Some(Value::Struct(_, fs)) | Some(Value::Variant(_, _, fs)) => {
                        fs.get(field).cloned()
                    }
                    _ => None,
                }
                .ok_or_else(|| RuntimeFault::RuntimeError(format!("missing field '{}'", label)))?;
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    apply_assign_op(&old_val, op, &rhs, &label)?
                };
                let new_v = self.world.reassign(Some(&old_val), new_v);
                if let Some(Value::Struct(_, fs)) | Some(Value::Variant(_, _, fs)) =
                    env.get_mut(base)
                {
                    fs.insert(field.clone(), new_v);
                }
            }
            LValue::TableField {
                table, key, field, ..
            } => {
                let kval = self.eval_expr(key, env, None, None)?;
                let idx = kval.row_index()?;
                let label = format!("{}[{}].{}", table, idx, field);
                let rows = self.world.tables.get_mut(table).ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("table '{}' empty", table))
                })?;
                let row = rows.get_mut(idx).ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!(
                        "table '{}' index {} out of bounds",
                        table, idx
                    ))
                })?;
                let old_val = row.get(field).cloned().ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("missing column '{}'", label))
                })?;
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    apply_assign_op(&old_val, op, &rhs, &label)?
                };
                let new_v = keep_int_ty(Some(&old_val), new_v);
                let v_disp = if self.world.trace_enabled {
                    new_v.display()
                } else {
                    String::new()
                };
                row.insert(field.clone(), new_v);
                if self.world.trace_enabled {
                    self.world.record_trace(
                        span.line,
                        "assign",
                        format!("{} {} => {}", label, op.as_str(), v_disp),
                        env,
                    );
                }
            }
            LValue::Index { base, index, .. } => {
                let iv = self.eval_expr(index, env, None, None)?;
                let bval = env.get(base).cloned().ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("undefined collection '{}'", base))
                })?;
                match bval {
                    Value::VecHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vecs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let old = Value::U64(v[idx]);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        v[idx] = nv.as_i128().unwrap_or(0) as u64;
                    }
                    Value::VecF64Handle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_f64s.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<f64> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let nv = match op {
                            AssignOp::Assign => rhs.as_f64().unwrap_or(0.0),
                            AssignOp::AddAssign => v[idx] + rhs.as_f64().unwrap_or(0.0),
                            AssignOp::SubAssign => v[idx] - rhs.as_f64().unwrap_or(0.0),
                        };
                        v[idx] = nv;
                    }
                    Value::VecStrHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_strs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<str> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        if let Value::Str(s) = rhs {
                            v[idx] = s;
                        }
                    }
                    Value::VecU8Handle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_u8s.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<u8> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<u8> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let old = Value::U64(v[idx] as u64);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        v[idx] = nv.as_i128().unwrap_or(0) as u8;
                    }
                    Value::VecF32Handle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_f32s.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<f32> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<f32> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let cur = v[idx] as f64;
                        let nv = match op {
                            AssignOp::Assign => rhs.as_f64().unwrap_or(0.0),
                            AssignOp::AddAssign => cur + rhs.as_f64().unwrap_or(0.0),
                            AssignOp::SubAssign => cur - rhs.as_f64().unwrap_or(0.0),
                        };
                        v[idx] = nv as f32;
                    }
                    Value::VecStructHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_structs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<struct> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        v[idx] = rhs;
                    }
                    Value::MapHandle(mid) => {
                        let k = iv.as_i128().unwrap_or(0) as u64;
                        let stored = self
                            .world
                            .maps
                            .get(mid)
                            .ok_or_else(|| RuntimeFault::RuntimeError("invalid Map handle".into()))?
                            .get(&k)
                            .cloned();
                        let old = self.world.element(Container::Map(mid), stored);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        self.world.maps[mid].insert(k, nv);
                    }
                    Value::StrMapHandle(mid) => {
                        let k = match iv {
                            Value::Str(s) => s,
                            o => o.display(),
                        };
                        let stored = self
                            .world
                            .smaps
                            .get(mid)
                            .ok_or_else(|| {
                                RuntimeFault::RuntimeError("invalid Map<str,V> handle".into())
                            })?
                            .get(&k)
                            .cloned();
                        let old = self.world.element(Container::StrMap(mid), stored);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        self.world.smaps[mid].insert(k, nv);
                    }
                    _ => {
                        return Err(RuntimeFault::RuntimeError(format!(
                            "cannot index-assign into '{}'",
                            base
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}
