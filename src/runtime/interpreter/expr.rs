use super::methods::{float_elem, str_elem, word_elem};
use super::*;
use crate::verify::expr_ty::vec_elem_ty;

impl<'a> Interpreter<'a> {
    pub(super) fn eval_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        self.tick()?;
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
            Expr::StrLit(s, _) => Ok(Value::Str(s.clone())),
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
            Expr::Old(inner, _) => {
                let mut oe = old_env.cloned().unwrap_or_else(|| env.clone());
                let saved_tables = self.world.tables.clone();
                if let Some(ot) = old_tables {
                    self.world.tables = ot.clone();
                }
                let res = self.eval_expr(inner, &mut oe, old_env, old_tables);
                self.world.tables = saved_tables;
                res
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.eval_expr(inner, env, old_env, old_tables)?;
                match op {
                    UnaryOp::Not => Ok(Value::Bool(!v.as_bool().unwrap_or(false))),
                    UnaryOp::Neg => match v {
                        Value::F64(f) => Ok(Value::F64(-f)),
                        _ => {
                            let n = v.as_i128().unwrap_or(0);
                            Ok(Value::I64((-n) as i64))
                        }
                    },
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.eval_binary(*op, lhs, rhs, expr, env, old_env, old_tables)
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                let base = self.eval_expr(inner, env, old_env, old_tables)?;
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
            Expr::TableIndex { table, key, .. } => {
                self.eval_table_index(table, key, env, old_env, old_tables)
            }
            Expr::StructLit { name, fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let v = self.eval_expr(v, env, old_env, old_tables)?;
                    let ty = self.types.field(name, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref()));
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
                    let v = self.eval_expr(v, env, old_env, old_tables)?;
                    let ty = self.types.variant_field(typestate, variant, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref()));
                }
                Ok(Value::Variant(typestate.clone(), variant.clone(), map))
            }
            Expr::Call { callee, args, .. } => {
                self.eval_call(callee, args, env, old_env, old_tables)
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.eval_method_call(receiver, method, args, env, old_env, old_tables),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let recv_val = self.eval_expr(receiver, env, old_env, old_tables)?;
                let tmp_name = format!("__ax_recv_expr_{}__", env.len());
                let saved = env.insert(tmp_name.clone(), recv_val);
                let res = self.eval_method_call(&tmp_name, method, args, env, old_env, old_tables);
                let updated = env.remove(&tmp_name);
                if let Some(prev) = saved {
                    env.insert(tmp_name, prev);
                }
                if res.is_ok() {
                    if let (Some((root, fields)), Some(new_val)) =
                        (extract_mut_target(receiver), updated)
                    {
                        write_back_mut_target(env, &root, &fields, new_val);
                    }
                }
                res
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, env, old_env, old_tables)
            }
            Expr::TierRpc { body, .. } => match self.exec_block(body, env)? {
                ControlFlow::Normal(v) | ControlFlow::Return(v) => Ok(v),
                ControlFlow::Break | ControlFlow::Continue => Ok(Value::Unit),
            },
            Expr::Match {
                scrutinee, arms, ..
            } => self.eval_match(scrutinee, arms, env, old_env, old_tables),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.eval_expr(cond, env, old_env, old_tables)?;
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
                self.handlers.push((effect.clone(), arms.clone()));
                let res = self.eval_expr(body, env, old_env, old_tables);
                self.handlers.pop();
                res
            }
            Expr::Closure { .. } | Expr::FormatStr { .. } if self.probe.is_some() => {
                Err(live::unsupported("closures or string interpolation"))
            }
            Expr::Closure { params, body, .. } => {
                let captured = Arc::new(env.clone());
                Ok(Value::ClosureVal(params.clone(), body.clone(), captured))
            }
            Expr::Comptime { expr: inner, .. } => {
                self.eval_own_body(inner, env, old_env, old_tables)
            }
            Expr::Try { expr: inner, .. } => self.eval_try(inner, env, old_env, old_tables),
            Expr::FormatStr { parts, .. } => self.eval_format_str(parts, env, old_env, old_tables),
            Expr::VecLit { elems, .. } => self.eval_vec_lit(elems, None, env, old_env, old_tables),
        }
    }

    #[inline(never)]
    fn eval_try(
        &mut self,
        inner: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let v = self.eval_expr(inner, env, old_env, old_tables)?;
        if let Value::Variant(ref ts, ref variant, ref fields) = v {
            if let Some(kind) = self.types.classify_try_ty(&TypeExpr::Named(ts.clone())) {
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
        }
        Ok(v)
    }

    #[inline(never)]
    fn eval_table_index(
        &mut self,
        table: &str,
        key: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let kv = self.eval_expr(key, env, old_env, old_tables)?;
        if let Some(bval) = env.get(table).cloned() {
            return match bval {
                Value::VecHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v =
                        self.world.vecs.get(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::U64(val))
                }
                Value::VecF64Handle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_f64s.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                    })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<f64> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::F64(val))
                }
                Value::VecStrHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_strs.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                    })?;
                    let val = v.get(idx).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<str> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::Str(val))
                }
                Value::VecU8Handle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_u8s.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<u8> handle".into())
                    })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<u8> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::U64(val as u64))
                }
                Value::VecF32Handle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_f32s.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f32> handle".into())
                    })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<f32> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::F64(val as f64))
                }
                Value::VecStructHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_structs.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                    })?;
                    let val = v.get(idx).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<struct> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(val)
                }
                Value::MapHandle(mid) => {
                    let k = MapKey::new(kv)?;
                    let m =
                        self.world.maps.get(mid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Map handle".into())
                        })?;
                    Ok(self.world.element(Container::Map(mid), m.get(&k).cloned()))
                }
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
                RuntimeFault::RuntimeError(format!("table '{}' missing key {}", table, idx))
            })?;
        Ok(Value::Struct(table.to_string(), row))
    }

    #[inline(never)]
    fn eval_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let sv = self.eval_expr(scrutinee, env, old_env, old_tables)?;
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
                (Pattern::Str(s), Value::Str(vs)) => s == vs,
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
                        if !bound.iter().any(|b| b == k) {
                            if let Some(updated) = arm_env.get(k) {
                                *v = updated.clone();
                            }
                        }
                    }
                };
                if let Some(ref g) = arm.guard {
                    let gv = self.eval_expr(g, &mut arm_env, old_env, old_tables);
                    sync_outer(env, &arm_env, &bound_names);
                    let taken = gv?.as_bool() == Some(true);
                    self.observe_condition(g, taken);
                    if !taken {
                        continue;
                    }
                }
                let res = self.eval_expr(&arm.body, &mut arm_env, old_env, old_tables);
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
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let mut out = String::new();
        for p in parts {
            match p {
                FormatPart::Lit(s) => out.push_str(s),
                FormatPart::Expr(pe) => {
                    let v = self.eval_expr(pe, env, old_env, old_tables)?;
                    match v {
                        Value::Str(s) => out.push_str(&s),
                        Value::F64(f) => out.push_str(&format!("{}", f)),
                        other => out.push_str(&other.display()),
                    }
                }
            }
        }
        Ok(Value::Str(out))
    }

    /// `ty` is the type of the place that gets the vector, if that is known.
    #[inline(never)]
    pub(super) fn eval_vec_lit(
        &mut self,
        elems: &[Expr],
        ty: Option<&TypeExpr>,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let mut vals = Vec::with_capacity(elems.len());
        for el in elems {
            vals.push(self.eval_expr(el, env, old_env, old_tables)?);
        }
        let of_floats = ty.is_some_and(|ty| {
            matches!(self.types.resolve(ty),
                TypeExpr::Named(name) if vec_elem_ty(name) == Some(TypeExpr::F64))
        });
        let vec = match vals.first() {
            first if of_floats || matches!(first, Some(Value::F64(_))) => {
                let id = self.world.vec_f64s.len();
                let floats = vals.iter().map(|v| float_elem("Vec<f64>", Some(v)));
                self.world.vec_f64s.push(floats.collect::<Result<_, _>>()?);
                Value::VecF64Handle(id)
            }
            Some(Value::Str(_)) => {
                let id = self.world.vec_strs.len();
                let strs = vals.iter().map(|v| str_elem(Some(v)).cloned());
                self.world.vec_strs.push(strs.collect::<Result<_, _>>()?);
                Value::VecStrHandle(id)
            }
            Some(Value::Struct(_, _)) | Some(Value::Variant(_, _, _)) => {
                let id = self.world.vec_structs.len();
                self.world.vec_structs.push(vals);
                Value::VecStructHandle(id)
            }
            _ => {
                let id = self.world.vecs.len();
                let words = vals.iter().map(|v| match v {
                    // See `only_counts`.
                    Value::Unit | Value::TensorPtr(_) => Ok(0),
                    v if v.container().is_some() => Ok(0),
                    v => word_elem("Vec", Some(v)),
                });
                self.world.vecs.push(words.collect::<Result<_, _>>()?);
                Value::VecHandle(id)
            }
        };
        Ok(self.world.own(vec))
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
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        if op == BinOp::And {
            let l = self.eval_expr(lhs, env, old_env, old_tables)?;
            self.observe_condition(lhs, l.as_bool() == Some(true));
            if l.as_bool() == Some(false) {
                return Ok(Value::Bool(false));
            }
            return self.eval_expr(rhs, env, old_env, old_tables);
        }
        if op == BinOp::Or {
            let l = self.eval_expr(lhs, env, old_env, old_tables)?;
            self.observe_condition(lhs, l.as_bool() == Some(true));
            if l.as_bool() == Some(true) {
                return Ok(Value::Bool(true));
            }
            return self.eval_expr(rhs, env, old_env, old_tables);
        }
        let l = self.eval_expr(lhs, env, old_env, old_tables)?;
        let r = self.eval_expr(rhs, env, old_env, old_tables)?;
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
            BinOp::Div => eval_arith_div(&l, &r, &fmt::format_expr(expr)),
            BinOp::Mod => eval_arith_mod(&l, &r, &fmt::format_expr(expr)),
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                Ok(eval_bitwise(op, &l, &r))
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    #[inline(never)]
    pub(super) fn eval_call(
        &mut self,
        callee: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        // The variable of a function reference can have the name of another function.
        let target = match env.get(callee) {
            Some(Value::FnRef(target)) if self.probe.is_none() => Some(target.clone()),
            Some(Value::FnRef(_)) => return Err(live::unsupported("indirect calls")),
            Some(Value::ClosureVal(cparams, cbody, captured)) => {
                let (cparams, cbody) = (cparams.clone(), cbody.clone());
                let captured = captured.clone();
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
                }
                let mut cenv = Arc::unwrap_or_clone(captured);
                for (p, v) in cparams.into_iter().zip(eval_args) {
                    cenv.insert(p, v);
                }
                return self.eval_own_body(&cbody, &mut cenv, old_env, old_tables);
            }
            _ => None,
        };
        let callee = target.as_deref().unwrap_or(callee);
        if callee == "assert" && args.len() == 1 {
            let v = self.eval_expr(&args[0].expr, env, old_env, old_tables)?;
            if v.as_bool() != Some(true) {
                return Err(RuntimeFault::AssertionFailed(fmt::format_expr(
                    &args[0].expr,
                )));
            }
            return Ok(Value::Unit);
        }
        if callee == "assert_eq" && args.len() == 2 {
            let a = self.eval_expr(&args[0].expr, env, old_env, old_tables)?;
            let b = self.eval_expr(&args[1].expr, env, old_env, old_tables)?;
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
            evaluated.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
            if a.mode == ParamMode::Mut {
                if let Some((root, fields)) = extract_mut_target(&a.expr) {
                    mut_targets.push((idx, root, fields));
                }
            }
        }
        let extern_ret_ty = self
            .types
            .extern_fn(callee)
            .filter(|ef| ef.trusted_stdlib || !self.fns.contains_key(callee))
            .map(|ef| ef.ret_ty.clone());
        if let Some(ret_ty) = extern_ret_ty {
            if self.probe.is_some() {
                return Err(live::unsupported("extern calls"));
            }
            if let Some(res) = crate::stdlib::call_extern_runtime(
                callee,
                &evaluated,
                self.module.module(),
                &mut self.world,
                &mut self.resources,
            ) {
                return res.map(|v| self.conform(v, &ret_ty));
            }
        }
        if !self.fns.contains_key(callee) && (callee == "labs" || callee == "abs") {
            let v = evaluated.first().and_then(|x| x.as_i128()).unwrap_or(0);
            return Ok(Value::I64(v.unsigned_abs() as i64));
        }
        let res = self.call_fn(callee, &mut evaluated)?;
        for (idx, root, fields) in mut_targets {
            write_back_mut_target(env, &root, &fields, evaluated[idx].clone());
        }
        Ok(res)
    }
}
