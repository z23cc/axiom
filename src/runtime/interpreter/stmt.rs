use super::methods::{float_elem, str_elem, word_elem};
use super::*;

impl<'a> Interpreter<'a> {
    pub(super) fn exec_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        match self.exec_stmts(blk, env) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(ControlFlow::Return(*v)),
            Err(RuntimeFault::BreakFromExpr) => Ok(ControlFlow::Break),
            Err(RuntimeFault::ContinueFromExpr) => Ok(ControlFlow::Continue),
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
            Err(RuntimeFault::BreakFromExpr | RuntimeFault::ContinueFromExpr) => Ok(Value::Unit),
            res => res,
        }
    }

    pub(super) fn exec_stmts(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        for stmt in &blk.stmts {
            // The drop pass added these to the program, so they use no fuel.
            if let Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver, method, ..
                },
                ..
            } = stmt
            {
                if matches!(method.as_str(), "__drop" | "__retain") {
                    match env.get(receiver) {
                        Some(v) if method == "__drop" => self.world.release(v),
                        Some(v) => self.world.retain(v),
                        None => {}
                    }
                    continue;
                }
            }
            self.tick()?;
            match stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    let mut v = match value {
                        Expr::VecLit { elems, .. } => {
                            self.tick()?;
                            self.eval_vec_lit(elems, ty.as_ref(), env, None, None)?
                        }
                        _ => self.eval_expr(value, env, None, None)?,
                    };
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
                    self.observe_condition(cond, taken);
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "branch",
                            format!("if ({}) => {}", fmt::format_expr(cond), taken),
                            env,
                        );
                    }
                    if taken {
                        match self.exec_block(then_blk, env)? {
                            ControlFlow::Normal(_) => {}
                            other => return Ok(other),
                        }
                    } else if let Some(eb) = else_blk {
                        match self.exec_block(eb, env)? {
                            ControlFlow::Normal(_) => {}
                            other => return Ok(other),
                        }
                    }
                }
                Stmt::While {
                    cond, body, span, ..
                } => loop {
                    let taken = self.eval_expr(cond, env, None, None)?.as_bool() == Some(true);
                    self.observe_condition(cond, taken);
                    if !taken {
                        break;
                    }
                    self.tick()?;
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "while",
                            format!("loop ({}) => true", fmt::format_expr(cond)),
                            env,
                        );
                    }
                    match self.exec_block(body, env)? {
                        ControlFlow::Return(v) => return Ok(ControlFlow::Return(v)),
                        ControlFlow::Break => break,
                        ControlFlow::Continue | ControlFlow::Normal(_) => {}
                    }
                },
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
                        if let Some(probe) = &mut self.probe {
                            probe.decision(start.span(), format!("{var} = {i} in {s}..{e}"), true);
                        }
                        env.insert(var.clone(), Value::U64(i));
                        let flow = self.exec_block(body, env)?;
                        match flow {
                            ControlFlow::Return(v) if matches!(stmt, Stmt::ForRange { .. }) => {
                                return Ok(ControlFlow::Return(v));
                            }
                            ControlFlow::Break => break,
                            ControlFlow::Continue
                            | ControlFlow::Normal(_)
                            | ControlFlow::Return(_) => {}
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
                Stmt::Parallel { body, .. } => match self.exec_block(body, env)? {
                    ControlFlow::Normal(_) => {}
                    other => return Ok(other),
                },
                Stmt::Spawn { body, .. } => self.spawn(body, env)?,
                Stmt::Arena { body, .. } => {
                    if self.probe.is_some() {
                        return Err(live::unsupported("arena blocks"));
                    }
                    unsafe { crate::backend::jit_rt::axiom_arena_enter() };
                    let res = self.exec_block(body, env);
                    unsafe { crate::backend::jit_rt::axiom_arena_exit() };
                    match res? {
                        ControlFlow::Normal(_) => {}
                        other => return Ok(other),
                    }
                }
                Stmt::Break(_) => return Ok(ControlFlow::Break),
                Stmt::Continue(_) => return Ok(ControlFlow::Continue),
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
        for (index, item) in items.into_iter().enumerate() {
            self.tick()?;
            if let Some(probe) = &mut self.probe {
                probe.decision(
                    iter.span(),
                    format!("{var} in {} at index {index}", fmt::format_expr(iter)),
                    true,
                );
            }
            env.insert(var.to_string(), item);
            match self.exec_block(body, env)? {
                ControlFlow::Return(v) => return Ok(ControlFlow::Return(v)),
                ControlFlow::Break => break,
                ControlFlow::Continue | ControlFlow::Normal(_) => {}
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
                        v[idx] = word_elem("Vec", Some(&nv))?;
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
                        let rhs = float_elem("Vec<f64>", Some(&rhs))?;
                        let nv = match op {
                            AssignOp::Assign => rhs,
                            AssignOp::AddAssign => v[idx] + rhs,
                            AssignOp::SubAssign => v[idx] - rhs,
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
                        v[idx] = str_elem(Some(&rhs))?.clone();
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
                        v[idx] = word_elem("Vec<u8>", Some(&nv))? as u8;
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
                        let rhs = float_elem("Vec<f32>", Some(&rhs))?;
                        let nv = match op {
                            AssignOp::Assign => rhs,
                            AssignOp::AddAssign => cur + rhs,
                            AssignOp::SubAssign => cur - rhs,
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
                        let k = MapKey::new(iv)?;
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
