use super::*;

/// Whether the number `a` is less than `b`.
fn below(a: &Value, b: &Value) -> bool {
    match (a.as_i128(), b.as_i128()) {
        (Some(a), Some(b)) => a < b,
        _ => a.as_f64() < b.as_f64(),
    }
}

/// The variables of a block, with what their names meant before.
#[derive(Default)]
struct Hidden<'a> {
    first: Option<(&'a str, Option<Value>)>,
    rest: Vec<(&'a str, Option<Value>)>,
}

fn end_scope(env: &mut BTreeMap<String, Value>, hidden: Hidden<'_>) {
    for (name, before) in hidden.rest.into_iter().rev().chain(hidden.first) {
        match before {
            Some(value) => set_binding(env, name, value),
            None => {
                env.remove(name);
            }
        };
    }
}

/// While a `par_for` adds to an `i64`, its exact sum is `high_half * 2^64 + total`: only the sum at
/// the end has to fit.
pub(super) fn high_half(total: &str) -> String {
    format!("{total}$high")
}

/// Returns the name of the sum, unless a `par_for` around this one has begun it.
fn begin_sum<'s>(
    reduce: &'s Option<(String, BinOp)>,
    env: &mut BTreeMap<String, Value>,
) -> Option<&'s str> {
    let (total, op) = reduce.as_ref()?;
    let high = high_half(total);
    let is_exact = *op == BinOp::Add && matches!(env.get(total), Some(Value::I64(_)));
    if !is_exact || env.contains_key(&high) {
        return None;
    }
    env.insert(high, Value::I64(0));
    Some(total)
}

/// The variable `term$N` in `total + term$N`, as `name_terms` leaves it.
fn term_of(value: &Expr) -> Option<&Expr> {
    match value {
        Expr::Binary {
            op: BinOp::Add,
            rhs,
            ..
        } if matches!(rhs.as_ref(), Expr::Var(name, _) if name.starts_with("term$")) => Some(rhs),
        _ => None,
    }
}

/// Adds `term` to `total` if that is an exact sum.
fn add_term(total: &str, term: &Expr, env: &mut BTreeMap<String, Value>) -> bool {
    let Expr::Var(term, _) = term else {
        return false;
    };
    let high_half = high_half(total);
    let number = |name: &str| env.get(name).and_then(Value::as_i128);
    let (Some(term), Some(high), Some(low)) = (number(term), number(&high_half), number(total))
    else {
        return false;
    };
    let sum = (high << 64) + low + term;
    let low = sum as i64;
    let high = (sum - low as i128) >> 64;
    set_binding(env, total, Value::I64(low));
    env.insert(high_half, Value::I64(high as i64));
    true
}

fn end_sum(total: &str, env: &mut BTreeMap<String, Value>) -> Result<(), RuntimeFault> {
    match env.remove(&high_half(total)) {
        Some(Value::I64(0)) => Ok(()),
        _ => Err(RuntimeFault::Overflow(format!("i64_overflow on {total}"))),
    }
}

fn set_binding(env: &mut BTreeMap<String, Value>, name: &str, value: Value) {
    if let Some(slot) = env.get_mut(name) {
        *slot = value;
    } else {
        env.insert(name.to_owned(), value);
    }
}

impl<'a> Interpreter<'a> {
    pub(super) fn exec_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        let mut hidden = Hidden::default();
        let flow = match self.exec_stmts(blk, env, &mut hidden) {
            Err(RuntimeFault::ReturnFromExpr(v)) => ControlFlow::Return(*v),
            Err(RuntimeFault::BreakFromExpr) => ControlFlow::Break,
            Err(RuntimeFault::ContinueFromExpr) => ControlFlow::Continue,
            flow => flow?,
        };
        end_scope(env, hidden);
        Ok(flow)
    }

    /// Evaluates a body that native code compiles as its own function (a closure, a handler
    /// arm, a contract, `comptime`). A `return` there leaves that body only.
    pub(super) fn eval_own_body(
        &mut self,
        body: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        match self.eval_expr(body, env) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(*v),
            Err(RuntimeFault::BreakFromExpr | RuntimeFault::ContinueFromExpr) => Ok(Value::Unit),
            res => res,
        }
    }

    pub(super) fn scope(&self, vars: &BTreeMap<String, Value>) -> Scope {
        Scope {
            vars: vars.clone(),
            on_entry: self.on_entry.clone(),
        }
    }

    /// Evaluates `body` with `params` in the place that `scope` belongs to.
    pub(super) fn eval_in(
        &mut self,
        body: &Expr,
        mut scope: Scope,
        params: impl IntoIterator<Item = (String, Value)>,
    ) -> Result<Value, RuntimeFault> {
        scope.vars.extend(params);
        let of_caller = std::mem::replace(&mut self.on_entry, scope.on_entry);
        let value = self.eval_own_body(body, &mut scope.vars);
        self.on_entry = of_caller;
        value
    }

    pub(super) fn call_closure(
        &mut self,
        closure: &Closure,
        mut args: Vec<Value>,
    ) -> Result<Value, RuntimeFault> {
        let Some((params, ret)) = &closure.ty else {
            let args = closure.params.iter().cloned().zip(args);
            return self.eval_in(&closure.body, closure.captured.clone(), args);
        };
        for (arg, ty) in args.iter_mut().zip(params) {
            *arg = self.conform(std::mem::replace(arg, Value::Unit), ty);
        }
        let args = closure.params.iter().cloned().zip(args);
        let value = self.eval_in(&closure.body, closure.captured.clone(), args)?;
        Ok(self.conform(value, ret))
    }

    /// The value of a clause of a contract. No native program runs it, so it changes neither the
    /// variables nor what the program can count.
    pub(super) fn eval_contract(
        &mut self,
        clause: &Expr,
        env: &BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let counting = self.world.stop_counting();
        let value = self.eval_own_body(clause, &mut env.clone());
        self.world.count_again(counting);
        value
    }

    /// The value of a `decreases`. A proof takes it in unbounded integers and does not ask whether
    /// it has a fault, so a measure without a value here is no fault of the program.
    fn eval_measure(
        &mut self,
        measure: &Expr,
        env: &BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let outer = std::mem::replace(&mut self.in_measure, true);
        let value = self.eval_contract(measure, env);
        self.in_measure = outer;
        value.map_err(|fault| match fault {
            RuntimeFault::Overflow(_) | RuntimeFault::Underflow(_) => {
                RuntimeFault::NotSimulated("unbounded integers for `decreases`")
            }
            fault if fault.is_inconclusive() => fault,
            _ => RuntimeFault::NotSimulated("value for a `decreases` that has a fault"),
        })
    }

    fn exec_stmts<'b>(
        &mut self,
        blk: &'b Block,
        env: &mut BTreeMap<String, Value>,
        hidden: &mut Hidden<'b>,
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
                    let mut v = self.eval_expr(value, env)?;
                    if let Some(ty) = ty {
                        v = self.conform(v, ty);
                    }
                    let v_disp = if self.world.trace_enabled {
                        v.display()
                    } else {
                        String::new()
                    };
                    let binding = (name.as_str(), env.insert(name.clone(), v));
                    if hidden.first.is_none() {
                        hidden.first = Some(binding);
                    } else {
                        hidden.rest.push(binding);
                    }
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
                        Some(e) => self.eval_expr(e, env)?,
                        None => Value::Unit,
                    };
                    return Ok(ControlFlow::Return(v));
                }
                Stmt::Fail {
                    err_name, message, ..
                } => {
                    let m = match message {
                        Some(e) => Some(self.eval_expr(e, env)?.display()),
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
                    let c = self.eval_expr(cond, env)?;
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
                    cond,
                    invariants,
                    decreases,
                    body,
                    span,
                } => {
                    let mut measure = None;
                    loop {
                        for invariant in invariants {
                            if self.eval_contract(invariant, env)?.as_bool() != Some(true) {
                                let clause = fmt::format_expr(invariant);
                                return Err(RuntimeFault::InvariantViolated(clause));
                            }
                        }
                        // The condition can change what the measure counts, so a proof takes it
                        // here. It counts only if the body runs.
                        let now = decreases.as_ref().map(|d| self.eval_measure(d, env));
                        let taken = self.eval_expr(cond, env)?.as_bool() == Some(true);
                        self.observe_condition(cond, taken);
                        if !taken {
                            break;
                        }
                        if let (Some(decreases), Some(now)) = (decreases, now) {
                            let now = now?;
                            let least = Value::U64(0);
                            if below(&now, &least)
                                || measure.is_some_and(|before| !below(&now, &before))
                            {
                                let clause = fmt::format_expr(decreases);
                                return Err(RuntimeFault::DecreasesViolated(clause));
                            }
                            measure = Some(now);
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
                    let s = self.eval_expr(start, env)?.as_i128().unwrap_or(0) as u64;
                    let e = self.eval_expr(end, env)?.as_i128().unwrap_or(0) as u64;
                    let total = match stmt {
                        Stmt::ParFor { reduce, .. } => begin_sum(reduce, env),
                        _ => None,
                    };
                    let before = Hidden {
                        first: Some((var, env.get(var).cloned())),
                        ..Default::default()
                    };
                    let mut returned = None;
                    for i in s..e {
                        self.tick()?;
                        if let Some(probe) = &mut self.probe {
                            probe.decision(start.span(), format!("{var} = {i} in {s}..{e}"), true);
                        }
                        set_binding(env, var, Value::U64(i));
                        let flow = self.exec_block(body, env)?;
                        match flow {
                            ControlFlow::Return(v) if matches!(stmt, Stmt::ForRange { .. }) => {
                                returned = Some(v);
                                break;
                            }
                            ControlFlow::Break => break,
                            ControlFlow::Continue
                            | ControlFlow::Normal(_)
                            | ControlFlow::Return(_) => {}
                        }
                    }
                    end_scope(env, before);
                    if let Some(total) = total {
                        end_sum(total, env)?;
                    }
                    if let Some(v) = returned {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    let items = self.eval_expr(iter, env)?;
                    let before = Hidden {
                        first: Some((var, env.get(var).cloned())),
                        ..Default::default()
                    };
                    let flow = self.exec_for_in(var, iter, items, body, env)?;
                    end_scope(env, before);
                    if let ControlFlow::Return(v) = flow {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::Parallel { body, .. } => match self.exec_parallel(body, env)? {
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
                    let _ = self.eval_expr(expr, env)?;
                }
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.eval_expr(tail, env)?;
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
        items: Value,
        body: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        let (container, items) = match items {
            Value::VecHandle(id) => (Container::Vec(id), self.world.vecs[id].clone()),
            other => {
                return Err(RuntimeFault::RuntimeError(format!(
                    "cannot iterate over {}",
                    other.display()
                )));
            }
        };
        for index in 0.. {
            let Some(item) = items.at(index) else { break };
            self.tick()?;
            if let Some(probe) = &mut self.probe {
                probe.decision(
                    iter.span(),
                    format!("{var} in {} at index {index}", fmt::format_expr(iter)),
                    true,
                );
            }
            set_binding(env, var, self.element(container, Some(item)));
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
        match target {
            LValue::Var(vname, _) => {
                let (op, value) = match term_of(value) {
                    Some(term) if add_term(vname, term, env) => return Ok(()),
                    Some(term) => (AssignOp::AddAssign, term),
                    None => (op, value),
                };
                let rhs = self.eval_expr(value, env)?;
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
                set_binding(env, vname, new_v);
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
                let rhs = self.eval_expr(value, env)?;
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
                let idx = self.eval_expr(key, env)?.row_index()?;
                let rhs = self.eval_expr(value, env)?;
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
                let iv = self.eval_expr(index, env)?;
                let rhs = self.eval_expr(value, env)?;
                let bval = env.get(base).cloned().ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("undefined collection '{}'", base))
                })?;
                match bval {
                    Value::VecHandle(id) => {
                        let index = arg_u64(&[iv], 0);
                        let new = if op == AssignOp::Assign {
                            rhs
                        } else {
                            let old = self.world.vecs[id].get(index)?;
                            let old = self.element(Container::Vec(id), Some(old));
                            apply_assign_op(&old, op, &rhs, base)?
                        };
                        self.world.vecs[id].set(index, &new)?;
                    }
                    Value::MapHandle(id) => {
                        let key = MapKey::new(iv)?;
                        let new = if op == AssignOp::Assign {
                            rhs
                        } else {
                            let old = self.map_value(id, &key)?;
                            apply_assign_op(&old, op, &rhs, base)?
                        };
                        self.world.maps[id].insert(key, new);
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
