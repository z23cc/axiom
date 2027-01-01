use super::*;

impl<'a> Interpreter<'a> {
    pub(super) fn eval_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let glue = self.glue_call(expr);
        if !glue && self.fuel == Fuel::User {
            self.tick()?;
        }
        if let (Some(c), Some(module)) = (&self.coverage, self.coverage_module) {
            c.hit(module, Node::Expr(expr));
        }
        match expr {
            Expr::IntLit(v, _) => {
                if *v >= 0 && *v <= u64::MAX as i128 {
                    Ok(Value::U64(*v as u64))
                } else {
                    Ok(Value::I64(*v as i64))
                }
            }
            Expr::FloatLit(bits, _) => Ok(Value::F64(f64::from_bits(*bits))),
            Expr::BoolLit(b, _) => Ok(Value::Bool(*b)),
            Expr::StrLit(s, _) => Ok(Value::Str(s.as_str().into())),
            Expr::UnitLit(_) => Ok(Value::Unit),
            Expr::Hole { name, span } => {
                if let Some(probe) = &mut self.probe {
                    probe.capture(self.module.module(), *span, env)?;
                }
                Err(RuntimeFault::RuntimeError(format!(
                    "cannot execute incomplete typed hole `?{}`",
                    name.as_deref().unwrap_or("")
                )))
            }
            Expr::Var(n, _) => env
                .get(n)
                .cloned()
                .or_else(|| self.fns.contains_key(n).then(|| Value::FnRef(n.clone())))
                .ok_or_else(|| RuntimeFault::RuntimeError(format!("unknown var '{}'", n))),
            Expr::Old(inner, _) => self.eval_old(inner, env),
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.eval_expr(inner, env)?;
                match op {
                    UnaryOp::Not => Ok(Value::Bool(!v.as_bool().unwrap_or(false))),
                    UnaryOp::Neg => match v {
                        Value::F64(f) => Ok(Value::F64(-f)),
                        _ => self.negated(v.as_i128().unwrap_or(0)),
                    },
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => self.eval_binary(*op, lhs, rhs, expr, env),
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                let base = self.eval_expr(inner, env)?;
                match base {
                    Value::Struct(_, fs) | Value::Variant(_, _, fs) => {
                        fs.get(field).cloned().ok_or_else(|| {
                            RuntimeFault::RuntimeError(format!("missing field '{}'", field))
                        })
                    }
                    _ => Err(RuntimeFault::RuntimeError(format!(
                        "cannot read field '{}' on {}",
                        field,
                        base.display()
                    ))),
                }
            }
            Expr::TableIndex { table, key, .. } => self.eval_table_index(table, key, env),
            Expr::StructLit { name, fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let v = self.eval_expr(v, env)?;
                    let ty = self.types.field(name, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref())?);
                }
                Ok(Value::Struct(name.clone(), map))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let v = self.eval_expr(v, env)?;
                    let ty = self.types.variant_field(typestate, variant, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref())?);
                }
                Ok(Value::Variant(typestate.clone(), variant.clone(), map))
            }
            Expr::Call { callee, args, .. } if glue => {
                let caller = std::mem::replace(&mut self.fuel, Fuel::GlueArguments);
                let result = self.eval_call(callee, args, env);
                self.fuel = caller;
                result
            }
            Expr::Call { callee, args, .. } => self.eval_call(callee, args, env),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.eval_method_call(receiver, method, args, env),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let recv_val = self.eval_expr(receiver, env)?;
                let tmp_name = format!("__ax_recv_expr_{}__", env.len());
                let saved = env.insert(tmp_name.clone(), recv_val);
                let res = self.eval_method_call(&tmp_name, method, args, env);
                let updated = env.remove(&tmp_name);
                if let Some(prev) = saved {
                    env.insert(tmp_name, prev);
                }
                if res.is_ok()
                    && let (Some((root, fields)), Some(new_val)) =
                        (extract_mut_target(receiver), updated)
                {
                    write_back_mut_target(env, &root, &fields, new_val);
                }
                res
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, env)
            }
            Expr::TierRpc { body, .. } => match self.exec_block(body, env)? {
                ControlFlow::Normal(v) | ControlFlow::Return(v) => Ok(v),
                ControlFlow::Break | ControlFlow::Continue => Ok(Value::Unit),
            },
            Expr::Match {
                scrutinee, arms, ..
            } => self.eval_match(scrutinee, arms, env),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.eval_expr(cond, env)?;
                self.observe_condition(cond, c.as_bool() == Some(true));
                let (blk, other) = if c.as_bool() == Some(true) {
                    (then_blk, else_blk)
                } else {
                    (else_blk, then_blk)
                };
                match self.exec_block(blk, env)? {
                    ControlFlow::Normal(v) => Ok(self.join_if(v, other, env)),
                    ControlFlow::Return(v) => Err(RuntimeFault::ReturnFromExpr(Box::new(v))),
                    ControlFlow::Break => Err(RuntimeFault::BreakFromExpr),
                    ControlFlow::Continue => Err(RuntimeFault::ContinueFromExpr),
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.handlers.push(Handler {
                    effect: effect.clone(),
                    arms: arms.clone(),
                    scope: self.scope(env),
                });
                let res = self.eval_expr(body, env);
                self.handlers.pop();
                res
            }
            Expr::Closure { .. } | Expr::FormatStr { .. } if self.probe.is_some() => {
                Err(live::unsupported("closures or string interpolation"))
            }
            Expr::Closure { params, body, .. } => {
                let closure = Closure {
                    params: params.clone(),
                    body: body.clone(),
                    captured: self.scope(env),
                    ty: None,
                };
                Ok(Value::ClosureVal(Arc::new(closure)))
            }
            Expr::Comptime { expr: inner, .. } => self.eval_own_body(inner, env),
            Expr::Try { expr: inner, .. } => self.eval_try(inner, env),
            Expr::FormatStr { parts, .. } => self.eval_format_str(parts, env),
            Expr::VecLit { elems, ty, .. } => self.eval_vec_lit(elems, ty.as_ref(), env),
        }
    }

    #[inline(never)]
    fn eval_try(
        &mut self,
        inner: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let v = self.eval_expr(inner, env)?;
        if let Value::Variant(ref ts, ref variant, ref fields) = v
            && let Some(kind) = self.types.classify_try_ty(&TypeExpr::Named(ts.clone()))
        {
            match (kind, variant.as_str()) {
                (crate::verify::expr_ty::TryKind::Option { some_field, .. }, "Some") => {
                    if let Some(val) = fields.get(&some_field) {
                        return Ok(val.clone());
                    }
                }
                (crate::verify::expr_ty::TryKind::Option { .. }, "None") => {
                    return Err(RuntimeFault::ReturnFromExpr(Box::new(v)));
                }
                (crate::verify::expr_ty::TryKind::Result { ok_field, .. }, "Ok") => {
                    if let Some(val) = fields.get(&ok_field) {
                        return Ok(val.clone());
                    }
                }
                (crate::verify::expr_ty::TryKind::Result { .. }, "Err") => {
                    return Err(RuntimeFault::ReturnFromExpr(Box::new(v)));
                }
                _ => {}
            }
        }
        Ok(v)
    }

    #[inline(never)]
    fn eval_table_index(
        &mut self,
        table: &str,
        key: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let kv = self.eval_expr(key, env)?;
        if let Some(bval) = env.get(table).cloned() {
            return match bval {
                Value::VecHandle(id) => {
                    let stored = self.world.vecs[id].get(arg_u64(&[kv], 0))?;
                    self.element(Container::Vec(id), Some(stored))
                }
                Value::MapHandle(id) => self.map_value(id, &MapKey::new(kv)?),
                other => Err(RuntimeFault::RuntimeError(format!(
                    "cannot index {}",
                    other.display()
                ))),
            };
        }
        let idx = kv.row_index()?;
        let row = self
            .world
            .tables
            .get(table)
            .and_then(|rows| rows.get(idx))
            .cloned()
            .ok_or_else(|| {
                RuntimeFault::RuntimeError(format!("table '{}' index {} out of bounds", table, idx))
            })?;
        Ok(Value::Struct(table.to_string(), row))
    }

    #[inline(never)]
    fn eval_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let mut sv = self.eval_expr(scrutinee, env)?;
        // Source patterns see the member itself. Only generated drop and retain
        // matches inspect the synthetic enum that the drop pass works with.
        if let Some(Pattern::Variant { typestate, .. }) = arms.first().map(|arm| &arm.pattern)
            && crate::opt::unions::is_union_name(typestate)
        {
            let Some(tagged) = self.tag_for_cleanup(typestate, arms, sv) else {
                return Ok(Value::Unit);
            };
            sv = tagged;
        }
        fn match_pattern(
            pat: &Pattern,
            val: &Value,
            arm_env: &mut BTreeMap<String, Value>,
            bound_names: &mut Vec<String>,
        ) -> bool {
            match (pat, val) {
                (Pattern::Wildcard, _) => true,
                (Pattern::Bind(b), _) => {
                    arm_env.insert(b.clone(), val.clone());
                    bound_names.push(b.clone());
                    true
                }
                (Pattern::Bool(b), Value::Bool(vb)) => b == vb,
                (Pattern::Int(n), _) => val.as_i128() == Some(*n),
                (
                    Pattern::Range {
                        start,
                        end,
                        inclusive,
                    },
                    _,
                ) => val.as_i128().is_some_and(|n| {
                    if *inclusive {
                        n >= *start && n <= *end
                    } else {
                        n >= *start && n < *end
                    }
                }),
                (Pattern::Str(s), Value::Str(vs)) => Text::from(s.as_str()) == *vs,
                (Pattern::Or(alts), _) => {
                    for alt in alts {
                        let snap_env = arm_env.clone();
                        let snap_len = bound_names.len();
                        if match_pattern(alt, val, arm_env, bound_names) {
                            return true;
                        }
                        *arm_env = snap_env;
                        bound_names.truncate(snap_len);
                    }
                    false
                }
                (Pattern::Tuple(pats), Value::Struct(_, fields)) if pats.len() == fields.len() => {
                    for (i, sub) in pats.iter().enumerate() {
                        let Some(fv) = fields.get(&format!("_{i}")) else {
                            return false;
                        };
                        if !match_pattern(sub, fv, arm_env, bound_names) {
                            return false;
                        }
                    }
                    true
                }
                (
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind,
                        ..
                    },
                    Value::Variant(st, svar, _),
                ) if (typestate == st || typestate.split('<').next() == st.split('<').next())
                    && variant == svar =>
                {
                    if let Some(b) = bind {
                        arm_env.insert(b.clone(), val.clone());
                        bound_names.push(b.clone());
                    }
                    true
                }
                _ => false,
            }
        }
        for arm in arms {
            let mut arm_env = env.clone();
            let mut bound_names: Vec<String> = Vec::new();
            let matched = match_pattern(&arm.pattern, &sv, &mut arm_env, &mut bound_names);
            if let Some(probe) = &mut self.probe {
                probe.decision(
                    scrutinee.span(),
                    format!(
                        "{} matches {}",
                        fmt::format_expr(scrutinee),
                        fmt::format_pattern(&arm.pattern)
                    ),
                    matched,
                );
            }
            if matched {
                let sync_outer = |env: &mut BTreeMap<String, Value>,
                                  arm_env: &BTreeMap<String, Value>,
                                  bound: &[String]| {
                    for (k, v) in env.iter_mut() {
                        if !bound.iter().any(|b| b == k)
                            && let Some(updated) = arm_env.get(k)
                        {
                            *v = updated.clone();
                        }
                    }
                };
                if let Some(ref g) = arm.guard {
                    let gv = self.eval_expr(g, &mut arm_env);
                    sync_outer(env, &arm_env, &bound_names);
                    let taken = gv?.as_bool() == Some(true);
                    self.observe_condition(g, taken);
                    if !taken {
                        continue;
                    }
                }
                let res = self.eval_expr(&arm.body, &mut arm_env);
                sync_outer(env, &arm_env, &bound_names);
                return res.map(|v| self.join_match(v, scrutinee, arms, env));
            }
        }
        Err(RuntimeFault::RuntimeError("non-exhaustive match".into()))
    }

    #[inline(never)]
    fn eval_format_str(
        &mut self,
        parts: &[FormatPart],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let mut out = Vec::new();
        for p in parts {
            let part = match p {
                FormatPart::Lit(s) => s.as_str().into(),
                FormatPart::Expr(pe) => self.eval_expr(pe, env)?.text(),
            };
            out.extend(part.bytes());
        }
        self.spend(out.len() / super::outside::BYTES_OF_A_STEP)?;
        Ok(Value::Str(Text::new(&out)))
    }

    /// `ty` is the type of the place that gets the vector, if that is known.
    #[inline(never)]
    pub(super) fn eval_vec_lit(
        &mut self,
        elems: &[Expr],
        ty: Option<&TypeExpr>,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let elem = ty.and_then(|ty| match self.types.resolve(ty) {
            TypeExpr::Named(name) => Elem::of(&self.types, name),
            _ => None,
        });
        let mut vals = Vec::with_capacity(elems.len());
        for el in elems {
            let val = self.eval_expr(el, env)?;
            // A wrong element stops the program before the next one runs.
            vals.push(match elem {
                Some(elem) => elem.hold(&val)?,
                None => val,
            });
        }
        let vec = match elem {
            Some(elem) => Vector::holding(elem, &vals)?,
            None => Vector::literal(&vals)?,
        };
        Ok(self.world.new_vec(vec))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn eval_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        expr: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        if op == BinOp::And {
            let l = self.eval_expr(lhs, env)?;
            self.observe_condition(lhs, l.as_bool() == Some(true));
            if l.as_bool() == Some(false) {
                return Ok(Value::Bool(false));
            }
            return self.eval_expr(rhs, env);
        }
        if op == BinOp::Or {
            let l = self.eval_expr(lhs, env)?;
            self.observe_condition(lhs, l.as_bool() == Some(true));
            if l.as_bool() == Some(true) {
                return Ok(Value::Bool(true));
            }
            return self.eval_expr(rhs, env);
        }
        if self.in_measure {
            return self.measure_binary(op, lhs, rhs, expr, env)?.into_value();
        }
        let l = self.eval_expr(lhs, env)?;
        let r = self.eval_expr(rhs, env)?;
        self.apply_binary(op, l, r, expr)
    }

    pub(super) fn apply_binary(
        &self,
        op: BinOp,
        l: Value,
        r: Value,
        expr: &Expr,
    ) -> Result<Value, RuntimeFault> {
        let is_float = matches!(l, Value::F64(_)) || matches!(r, Value::F64(_));
        if is_float {
            let lf = l.as_f64().unwrap_or(0.0);
            let rf = r.as_f64().unwrap_or(0.0);
            return match op {
                BinOp::Eq => Ok(Value::Bool(lf == rf)),
                BinOp::Ne => Ok(Value::Bool(lf != rf)),
                BinOp::Lt => Ok(Value::Bool(lf < rf)),
                BinOp::Le => Ok(Value::Bool(lf <= rf)),
                BinOp::Gt => Ok(Value::Bool(lf > rf)),
                BinOp::Ge => Ok(Value::Bool(lf >= rf)),
                BinOp::Add => Ok(Value::F64(lf + rf)),
                BinOp::Sub => Ok(Value::F64(lf - rf)),
                BinOp::Mul => Ok(Value::F64(lf * rf)),
                BinOp::Div => Ok(Value::F64(lf / rf)),
                BinOp::Mod => Ok(Value::F64(lf % rf)),
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unsupported float op {}",
                    op.as_str()
                ))),
            };
        }
        let (l, r) = same_int_ty(l, r);
        match op {
            BinOp::Eq => Ok(Value::Bool(values_eq(&l, &r))),
            BinOp::Ne => Ok(Value::Bool(!values_eq(&l, &r))),
            BinOp::Lt => Ok(Value::Bool(l.as_i128() < r.as_i128())),
            BinOp::Le => Ok(Value::Bool(l.as_i128() <= r.as_i128())),
            BinOp::Gt => Ok(Value::Bool(l.as_i128() > r.as_i128())),
            BinOp::Ge => Ok(Value::Bool(l.as_i128() >= r.as_i128())),
            BinOp::Add => eval_arith_add(&l, &r, &fmt::format_expr(expr)),
            BinOp::Sub => eval_arith_sub(&l, &r, &fmt::format_expr(expr)),
            BinOp::Mul => eval_arith_mul(&l, &r, &fmt::format_expr(expr)),
            BinOp::WrapAdd => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_add(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_add(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::WrapSub => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_sub(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_sub(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::WrapMul => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_mul(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_mul(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::Div => match (l.as_i128(), r.as_i128()) {
                (Some(n), Some(-1)) if n != i64::MIN.into() => self.negated(n),
                _ => eval_arith_div(&l, &r, &fmt::format_expr(expr)),
            },
            BinOp::Mod => eval_arith_mod(&l, &r, &fmt::format_expr(expr)),
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                eval_bitwise(op, &l, &r, || fmt::format_expr(expr))
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    /// `-n` as an `i64`. The negation of `i64::MIN` does not fit and wraps, except in a measure,
    /// which counts in unbounded integers.
    fn negated(&self, n: i128) -> Result<Value, RuntimeFault> {
        if self.in_measure && i64::try_from(-n).is_err() {
            return Err(RuntimeFault::Overflow(format!("i64_overflow on -({n})")));
        }
        Ok(Value::I64((-n) as i64))
    }

    #[inline(never)]
    pub(super) fn eval_call(
        &mut self,
        callee: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        // The variable of a function reference can have the name of another function.
        let target = match env.get(callee) {
            Some(Value::FnRef(target)) if self.probe.is_none() => Some(target.clone()),
            Some(Value::FnRef(_)) => return Err(live::unsupported("indirect calls")),
            Some(Value::ClosureVal(closure)) => {
                let closure = closure.clone();
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_expr(&a.expr, env)?);
                }
                return self.call_closure(&closure, eval_args);
            }
            _ => None,
        };
        let callee = target.as_deref().unwrap_or(callee);
        if callee == "assert" && args.len() == 1 {
            self.world.checks += 1;
            let v = self.eval_expr(&args[0].expr, env)?;
            if v.as_bool() != Some(true) {
                return Err(RuntimeFault::AssertionFailed(fmt::format_expr(
                    &args[0].expr,
                )));
            }
            return Ok(Value::Unit);
        }
        if callee == "assert_eq" && args.len() == 2 {
            self.world.checks += 1;
            let a = self.eval_expr(&args[0].expr, env)?;
            let b = self.eval_expr(&args[1].expr, env)?;
            if !values_eq(&a, &b) {
                return Err(RuntimeFault::AssertionFailed(format!(
                    "assert_eq failed: left = {}, right = {}",
                    a.display(),
                    b.display()
                )));
            }
            return Ok(Value::Unit);
        }
        let mut evaluated = Vec::with_capacity(args.len());
        let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
        for (idx, a) in args.iter().enumerate() {
            evaluated.push(self.eval_expr(&a.expr, env)?);
            if a.mode == ParamMode::Mut
                && let Some((root, fields)) = extract_mut_target(&a.expr)
            {
                mut_targets.push((idx, root, fields));
            }
        }
        let external = self
            .types
            .extern_fn(callee)
            .filter(|ef| ef.trusted_stdlib || !self.fns.contains_key(callee))
            .cloned();
        if let Some(external) = external {
            if self.world.sandbox.is_some() {
                return Err(RuntimeFault::RuntimeError(format!(
                    "sandbox denied extern {callee}"
                )));
            }
            if self.probe.is_some() {
                return Err(live::unsupported("extern calls"));
            }
            if self.refused.is_some() {
                let what = format!("the foreign function `{callee}`");
                return Err(RuntimeFault::Refused(what));
            }
            let symbol = external.link_name;
            let signature = external.c_signature;
            let signature = signature.expect("`Interpreter::new` resolves the C types");
            let params = external.params.iter().zip(&signature.params);
            for (arg, (p, c)) in evaluated.iter_mut().zip(params) {
                if let (Some(n), Some((least, most))) = (arg.as_i128(), c.range())
                    && (n < least.into() || n > most.into())
                {
                    return Err(RuntimeFault::Overflow(format!(
                        "{n} does not fit the C type of a parameter of `{symbol}`"
                    )));
                }
                *arg = self.conform(arg.clone(), &p.ty)?;
            }
            if let Some(res) = crate::stdlib::call_extern_runtime(
                &symbol,
                &evaluated,
                self.module.module(),
                &mut self.world,
                &mut self.resources,
            ) {
                let v = match res? {
                    Value::I64(n) if signature.ret == CType::Bool => Value::Bool(n != 0),
                    Value::U64(n) if signature.ret == CType::Bool => Value::Bool(n != 0),
                    Value::U64(n) => Value::U64(signature.ret.narrow(n)),
                    Value::I64(n) => Value::I64(signature.ret.narrow(n as u64) as i64),
                    v => v,
                };
                return self.conform(v, &external.ret_ty);
            }
        }
        let res = self.call_fn(callee, &mut evaluated)?;
        for (idx, root, fields) in mut_targets {
            write_back_mut_target(env, &root, &fields, evaluated[idx].clone());
        }
        Ok(res)
    }
}
