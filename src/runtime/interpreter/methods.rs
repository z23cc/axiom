use super::*;
use crate::check::{parse_channel_elem_ty, parse_map_kv_tys};
use crate::opt::mono::merged_stage;
use crate::verify::expr_ty::{vec_elem_ty, wrong_elem_in_closure};

fn wrong_elem(vec: &str, value: Option<&Value>) -> RuntimeFault {
    let found = value.unwrap_or(&Value::Unit).display();
    RuntimeFault::RuntimeError(wrong_elem_in_closure(vec, &found))
}

/// `value` as an element of a `vec` of integers.
pub(super) fn word_elem(vec: &str, value: Option<&Value>) -> Result<u64, RuntimeFault> {
    let word = value.and_then(|v| v.as_i128().or(v.as_bool().map(i128::from)));
    Ok(word.ok_or_else(|| wrong_elem(vec, value))? as u64)
}

/// `value` as an element of a `vec` of floats.
pub(super) fn float_elem(vec: &str, value: Option<&Value>) -> Result<f64, RuntimeFault> {
    value
        .and_then(Value::as_f64)
        .ok_or_else(|| wrong_elem(vec, value))
}

/// `value` as an element of a `Vec<str>`.
pub(super) fn str_elem(value: Option<&Value>) -> Result<&String, RuntimeFault> {
    match value {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(wrong_elem("Vec<str>", value)),
    }
}

/// A value of a pipeline, for the `Vec` that keeps it. `lower_tries_and_ranges` makes a loop of
/// every pipeline whose values do not fit.
fn stage_item(value: &Value) -> Result<u64, RuntimeFault> {
    let item = match value {
        Value::Unit => Some(0),
        value => value.as_i128().and_then(|n| u64::try_from(n).ok()),
    };
    item.ok_or_else(|| {
        let value = value.display();
        RuntimeFault::RuntimeError(format!("a pipeline cannot keep {value} in a `Vec` of u64"))
    })
}

impl<'a> Interpreter<'a> {
    #[inline(never)]
    pub(super) fn eval_method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        if let ("U64" | "I64", "from_bits", [arg]) = (receiver, method, args) {
            let word = match self.eval_expr(&arg.expr, env, old_env, old_tables)? {
                Value::I64(n) => n as u64,
                Value::U64(n) => n,
                _ => {
                    return Err(RuntimeFault::RuntimeError(format!(
                        "{receiver}.from_bits requires an integer"
                    )))
                }
            };
            return Ok(if receiver == "U64" {
                Value::U64(word)
            } else {
                Value::I64(word as i64)
            });
        }
        // This dispatch also serves host I/O and native builtins. Live holes
        // only evaluate the pure prefix up to the first such operation.
        if self.probe.is_some() {
            return Err(live::unsupported("method calls"));
        }
        let (method, merged) = merged_stage(method);
        if let ("Range", "new", [lo, hi]) = (receiver, method, args) {
            let lo = stage_item(&self.eval_expr(&lo.expr, env, old_env, old_tables)?)?;
            let hi = stage_item(&self.eval_expr(&hi.expr, env, old_env, old_tables)?)?;
            return Ok(self.world.stage_vec((lo..hi).collect(), true));
        }
        // Zero-cost higher-order Vec combinators (`v.map(|x| ...)`, `v.filter(|x| ...)`, `v.fold(init, |a, x| ...)`, `.count()`, `.collect()`)
        if let Some(Value::VecHandle(vid)) = env.get(receiver).cloned() {
            if matches!(
                method,
                "map" | "filter" | "fold" | "count" | "collect" | "any" | "all" | "find"
            ) {
                let items = self.world.vecs.get(vid).cloned().unwrap_or_default();
                type ResolvedCallable = (
                    Vec<String>,
                    Box<Expr>,
                    BTreeMap<String, Value>,
                    Option<String>,
                );
                let resolve_fn_arg = |this: &mut Self,
                                      expr: &Expr,
                                      env: &mut BTreeMap<String, Value>,
                                      err_msg: &str|
                 -> Result<ResolvedCallable, RuntimeFault> {
                    if let Expr::Closure { params, body, .. } = expr {
                        return Ok((params.clone(), body.clone(), env.clone(), None));
                    }
                    match this.eval_expr(expr, env, old_env, old_tables)? {
                        Value::ClosureVal(params, body, cap_env) => {
                            Ok((params, body, Arc::unwrap_or_clone(cap_env), None))
                        }
                        Value::FnRef(fname) => Ok((
                            Vec::new(),
                            Box::new(Expr::UnitLit(Span::default())),
                            BTreeMap::new(),
                            Some(fname),
                        )),
                        _ => Err(RuntimeFault::RuntimeError(err_msg.into())),
                    }
                };
                return match method {
                    "count" => Ok(Value::U64(items.len() as u64)),
                    "collect" => Ok(self.world.stage_vec(items, false)),
                    "map" => {
                        let Some(a0) = args.first() else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.map expects a closure `|x| expr`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a0.expr,
                            env,
                            "Vec.map expects a closure `|x| expr`",
                        )?;
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        let mut out_vec = Vec::with_capacity(items.len());
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(p.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            out_vec.push(stage_item(&res)?);
                        }
                        Ok(self.world.stage_vec(out_vec, merged))
                    }
                    "filter" => {
                        let Some(a0) = args.first() else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.filter expects a closure `|x| pred`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a0.expr,
                            env,
                            "Vec.filter expects a closure `|x| pred`",
                        )?;
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        let mut out_vec = Vec::new();
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(p.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            if matches!(res, Value::Bool(true)) {
                                out_vec.push(val);
                            }
                        }
                        Ok(self.world.stage_vec(out_vec, merged))
                    }
                    "any" => {
                        let Some(a0) = args.first() else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.any expects a predicate `|x| pred`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a0.expr,
                            env,
                            "Vec.any expects a predicate `|x| pred`",
                        )?;
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(p.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            if matches!(res, Value::Bool(true)) {
                                return Ok(Value::Bool(true));
                            }
                        }
                        Ok(Value::Bool(false))
                    }
                    "all" => {
                        let Some(a0) = args.first() else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.all expects a predicate `|x| pred`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a0.expr,
                            env,
                            "Vec.all expects a predicate `|x| pred`",
                        )?;
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(p.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            if !matches!(res, Value::Bool(true)) {
                                return Ok(Value::Bool(false));
                            }
                        }
                        Ok(Value::Bool(true))
                    }
                    "find" => {
                        let Some(a0) = args.first() else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.find expects a predicate `|x| pred`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a0.expr,
                            env,
                            "Vec.find expects a predicate `|x| pred`",
                        )?;
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(p.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            if matches!(res, Value::Bool(true)) {
                                return Ok(Value::I64(val as i64));
                            }
                        }
                        Ok(Value::I64(-1))
                    }
                    "fold" => {
                        let init = if let Some(a0) = args.first() {
                            stage_item(&self.eval_expr(&a0.expr, env, old_env, old_tables)?)?
                        } else {
                            0
                        };
                        let Some(a1) = args.get(1) else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.fold expects `(init, |acc, x| expr)`".into(),
                            ));
                        };
                        let (params, body, base_env, fn_ref) = resolve_fn_arg(
                            self,
                            &a1.expr,
                            env,
                            "Vec.fold expects `(init, |acc, x| expr)`",
                        )?;
                        let ap = params.first().cloned().unwrap_or_else(|| "acc".into());
                        let xp = params.get(1).cloned().unwrap_or_else(|| "x".into());
                        let mut acc = init;
                        for val in items {
                            let res = if let Some(ref fname) = fn_ref {
                                self.call_fn(fname, &mut [Value::U64(acc), Value::U64(val)])?
                            } else {
                                let mut cenv = base_env.clone();
                                cenv.insert(ap.clone(), Value::U64(acc));
                                cenv.insert(xp.clone(), Value::U64(val));
                                self.eval_own_body(&body, &mut cenv, old_env, old_tables)?
                            };
                            acc = stage_item(&res)?;
                        }
                        Ok(Value::U64(acc))
                    }
                    _ => unreachable!(),
                };
            }
        }
        // Declarative columnar ops pass column name as first ident arg
        if self.tables_def.contains_key(receiver)
            && matches!(
                method,
                "sum" | "add_all" | "map_gpu" | "map_reduce_sum_gpu" | "gpu_apply" | "gpu_apply2"
            )
        {
            let col_name = match args.first().map(|a| &a.expr) {
                Some(Expr::Var(n, _)) => n.clone(),
                _ => return Err(RuntimeFault::RuntimeError("expected column name".into())),
            };
            match method {
                "sum" => {
                    let mut total: u64 = 0;
                    if let Some(rows) = self.world.tables.get(receiver) {
                        for r in rows {
                            let v = r.get(&col_name).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            total = total.wrapping_add(v);
                        }
                    }
                    return Ok(Value::U64(total));
                }
                "add_all" => {
                    let delta = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                v.update_bits(|n| n.wrapping_add(delta));
                            }
                        }
                    }
                    return Ok(Value::Unit);
                }
                "map_gpu" => {
                    let mul = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(1) as u64;
                    let add = self
                        .eval_expr(&args[2].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                v.update_bits(|n| n.wrapping_mul(mul).wrapping_add(add));
                            }
                        }
                    }
                    return Ok(Value::Unit);
                }
                "map_reduce_sum_gpu" => {
                    let mul = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(1) as u64;
                    let add = self
                        .eval_expr(&args[2].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    let mut total: u64 = 0;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                let n = v.update_bits(|n| n.wrapping_mul(mul).wrapping_add(add));
                                total = total.wrapping_add(n);
                            }
                        }
                    }
                    return Ok(Value::U64(total));
                }
                "gpu_apply" => {
                    let gpu_fn = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply expects @gpu fn name".into(),
                            ))
                        }
                    };
                    let extra_arg = if let Some(a2) = args.get(2) {
                        Some(self.eval_expr(&a2.expr, env, old_env, old_tables)?)
                    } else {
                        None
                    };
                    let n = self
                        .world
                        .tables
                        .get(receiver)
                        .map(|r| r.len())
                        .unwrap_or(0);
                    for idx in 0..n {
                        let cur_val = self.world.tables[receiver][idx]
                            .get(&col_name)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let mut cargs = match &extra_arg {
                            Some(ea) => vec![cur_val, ea.clone()],
                            None => vec![cur_val],
                        };
                        let new_val = self.call_fn(&gpu_fn, &mut cargs)?;
                        if let Some(rows) = self.world.tables.get_mut(receiver) {
                            let new_val = keep_int_ty(rows[idx].get(&col_name), new_val);
                            rows[idx].insert(col_name.clone(), new_val);
                        }
                    }
                    return Ok(Value::Unit);
                }
                "gpu_apply2" => {
                    let col_b = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply2 expects second column name".into(),
                            ))
                        }
                    };
                    let gpu_fn = match args.get(2).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply2 expects @gpu fn name".into(),
                            ))
                        }
                    };
                    let extra_arg = if let Some(a3) = args.get(3) {
                        Some(self.eval_expr(&a3.expr, env, old_env, old_tables)?)
                    } else {
                        None
                    };
                    let n = self
                        .world
                        .tables
                        .get(receiver)
                        .map(|r| r.len())
                        .unwrap_or(0);
                    for idx in 0..n {
                        let va = self.world.tables[receiver][idx]
                            .get(&col_name)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let vb = self.world.tables[receiver][idx]
                            .get(&col_b)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let mut cargs = match &extra_arg {
                            Some(ea) => vec![va, vb, ea.clone()],
                            None => vec![va, vb],
                        };
                        let new_val = self.call_fn(&gpu_fn, &mut cargs)?;
                        if let Some(rows) = self.world.tables.get_mut(receiver) {
                            let new_val = keep_int_ty(rows[idx].get(&col_name), new_val);
                            rows[idx].insert(col_name.clone(), new_val);
                        }
                    }
                    return Ok(Value::Unit);
                }
                _ => unreachable!(),
            }
        }
        let mut eval_args = Vec::new();
        for a in args {
            eval_args.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
        }
        match (receiver, method) {
            ("Str", "len") => {
                let s = match eval_args.first() {
                    Some(Value::Str(s)) => s.len() as u64,
                    _ => 0,
                };
                Ok(Value::U64(s))
            }
            ("Str", "eq") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(a)), Some(Value::Str(b))) if a == b
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "contains") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(a)), Some(Value::Str(b))) if a.contains(b.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "concat") => {
                let out = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(a)), Some(Value::Str(b))) => format!("{}{}", a, b),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "to_u64") => {
                let v = match eval_args.first() {
                    Some(Value::Str(s)) => s.trim().parse::<u64>().unwrap_or(0),
                    _ => 0,
                };
                Ok(Value::U64(v))
            }
            ("Str", "slice") => {
                let s = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let start = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let end = eval_args.get(2).and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let bytes = s.as_bytes();
                let out = if start >= bytes.len() || end <= start {
                    String::new()
                } else {
                    String::from_utf8_lossy(&bytes[start..end.min(bytes.len())]).into_owned()
                };
                Ok(Value::Str(out))
            }
            ("Str", "trim") => {
                let out = match eval_args.first() {
                    Some(Value::Str(s)) => s.trim().to_string(),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "starts_with") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(s)), Some(Value::Str(p))) if s.starts_with(p.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "ends_with") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(s)), Some(Value::Str(p))) if s.ends_with(p.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "replace") => {
                let out = match (eval_args.first(), eval_args.get(1), eval_args.get(2)) {
                    (Some(Value::Str(s)), Some(Value::Str(from)), Some(Value::Str(to))) => {
                        if from.is_empty() {
                            s.clone()
                        } else {
                            s.replace(from.as_str(), to.as_str())
                        }
                    }
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "split") => {
                let parts: Vec<String> = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(s)), Some(Value::Str(delim))) => {
                        if delim.is_empty() {
                            s.bytes().map(|b| (b as char).to_string()).collect()
                        } else {
                            s.split(delim.as_str()).map(String::from).collect()
                        }
                    }
                    _ => Vec::new(),
                };
                let id = self.world.vec_strs.len();
                self.world.vec_strs.push(parts);
                Ok(Value::VecStrHandle(id))
            }
            ("Str", "join") => {
                let out = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::VecStrHandle(vid)), Some(Value::Str(sep))) => self
                        .world
                        .vec_strs
                        .get(*vid)
                        .map(|v| v.join(sep.as_str()))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "to_lower") => {
                let out = match eval_args.first() {
                    Some(Value::Str(s)) => s.to_ascii_lowercase(),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "to_upper") => {
                let out = match eval_args.first() {
                    Some(Value::Str(s)) => s.to_ascii_uppercase(),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Time", "now_ms") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_time_now_ms()
            })),
            ("Time", "now_ns") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_time_now_ns()
            })),
            ("Fs", "read_text") => {
                let p = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
            }
            ("Fs", "write_text") => {
                let ok = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(p)), Some(Value::Str(c))) => std::fs::write(p, c).is_ok(),
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Str", "byte_at") => {
                let b = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(s)), Some(v)) => {
                        let idx = v.as_i128().unwrap_or(0) as usize;
                        s.as_bytes().get(idx).copied().unwrap_or(0) as u64
                    }
                    _ => 0,
                };
                Ok(Value::U64(b))
            }
            ("Str", "find_byte") => {
                let idx = match (eval_args.first(), eval_args.get(1), eval_args.get(2)) {
                    (Some(Value::Str(s)), Some(bv), Some(fv)) => {
                        let ch = (bv.as_i128().unwrap_or(0) as u64 & 0xff) as u8;
                        let from = fv.as_i128().unwrap_or(0).max(0) as usize;
                        let bytes = s.as_bytes();
                        if from >= bytes.len() {
                            -1i64
                        } else {
                            bytes[from..]
                                .iter()
                                .position(|&b| b == ch)
                                .map(|p| (from + p) as i64)
                                .unwrap_or(-1)
                        }
                    }
                    _ => -1,
                };
                Ok(Value::I64(idx))
            }
            ("Str", "count_byte") => {
                let cnt = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(s)), Some(bv)) => {
                        let ch = (bv.as_i128().unwrap_or(0) as u64 & 0xff) as u8;
                        s.as_bytes().iter().filter(|&&b| b == ch).count() as u64
                    }
                    _ => 0,
                };
                Ok(Value::U64(cnt))
            }
            ("Str", "parse_u64_at") => {
                let val = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(s)), Some(pv)) => {
                        let pos = pv.as_i128().unwrap_or(0).max(0) as usize;
                        let bytes = s.as_bytes();
                        let mut acc = 0u64;
                        let mut i = pos;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            acc = acc.wrapping_mul(10).wrapping_add((bytes[i] - b'0') as u64);
                            i += 1;
                        }
                        acc
                    }
                    _ => 0,
                };
                Ok(Value::U64(val))
            }
            ("Str", "eq_slice") => {
                let ok = match (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                ) {
                    (Some(Value::Str(src)), Some(st), Some(ln), Some(Value::Str(lit))) => {
                        let s = st.as_i128().unwrap_or(0) as usize;
                        let l = ln.as_i128().unwrap_or(0) as usize;
                        src.as_bytes()
                            .get(s..s.saturating_add(l))
                            .map(|sl| sl == lit.as_bytes())
                            .unwrap_or(false)
                    }
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Str", "slice_eq") => {
                let ok = match (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                    eval_args.get(4),
                ) {
                    (Some(Value::Str(src)), Some(s1), Some(l1), Some(s2), Some(l2)) => {
                        let a = s1.as_i128().unwrap_or(0) as usize;
                        let al = l1.as_i128().unwrap_or(0) as usize;
                        let b = s2.as_i128().unwrap_or(0) as usize;
                        let bl = l2.as_i128().unwrap_or(0) as usize;
                        match (
                            src.as_bytes().get(a..a.saturating_add(al)),
                            src.as_bytes().get(b..b.saturating_add(bl)),
                        ) {
                            (Some(x), Some(y)) => x == y,
                            _ => false,
                        }
                    }
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Io", "argc") => Ok(Value::U64(self.world.cli_args.len() as u64)),
            ("Io", "arg") => {
                let idx = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                Ok(Value::Str(
                    self.world.cli_args.get(idx).cloned().unwrap_or_default(),
                ))
            }
            ("Io", "env") => {
                let k = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                Ok(Value::Str(std::env::var(k).unwrap_or_default()))
            }
            ("Io", "exit") => {
                let code = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0);
                if code == 0 {
                    Ok(Value::Unit)
                } else {
                    Err(RuntimeFault::RuntimeError(format!("Io.exit({code})")))
                }
            }
            ("Io", "read_file") => {
                let p = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
            }
            ("Io", "read_sibling") => {
                if let (Some(Value::Str(bp)), Some(Value::Str(src)), Some(st), Some(ln)) = (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                ) {
                    let s = st.as_i128().unwrap_or(0) as usize;
                    let l = ln.as_i128().unwrap_or(0) as usize;
                    let name = src.get(s..s.saturating_add(l)).unwrap_or("");
                    let dir = std::path::Path::new(bp)
                        .parent()
                        .unwrap_or_else(|| std::path::Path::new(""));
                    let p = dir.join(format!("{}.ax", name));
                    Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
                } else {
                    Ok(Value::Str(String::new()))
                }
            }
            ("Io", "check_z3_buf") => Ok(Value::U64(2)),
            ("Out", "reset") => {
                self.world.out_buf.clear();
                Ok(Value::Unit)
            }
            ("Out", "str") => {
                if let Some(Value::Str(s)) = eval_args.first() {
                    self.world.out_buf.push_str(s);
                }
                Ok(Value::Unit)
            }
            ("Out", "u64") => {
                let v = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                self.world.out_buf.push_str(&v.to_string());
                Ok(Value::Unit)
            }
            ("Out", "byte") => {
                let b = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u8;
                self.world.out_buf.push(b as char);
                Ok(Value::Unit)
            }
            ("Out", "snapshot") => Ok(Value::Str(self.world.out_buf.clone())),
            ("Out", "sign_macho") | ("Out", "append_cert") => Ok(Value::Unit),
            ("Out", "slice") => {
                if let (Some(Value::Str(src)), Some(st), Some(ln)) =
                    (eval_args.first(), eval_args.get(1), eval_args.get(2))
                {
                    let s = st.as_i128().unwrap_or(0) as usize;
                    let l = ln.as_i128().unwrap_or(0) as usize;
                    if let Some(sub) = src.get(s..s.saturating_add(l)) {
                        self.world.out_buf.push_str(sub);
                    }
                }
                Ok(Value::Unit)
            }
            ("Out", "len") => Ok(Value::U64(self.world.out_buf.len() as u64)),
            ("Out", "write_file") | ("Out", "write_exec_file") => {
                let ok = match eval_args.first() {
                    Some(Value::Str(p)) => std::fs::write(p, &self.world.out_buf).is_ok(),
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            (tbl, "clear") if self.tables_def.contains_key(tbl) => {
                if let Some(rows) = self.world.tables.get_mut(tbl) {
                    rows.clear();
                }
                Ok(Value::Unit)
            }
            ("Clock", "now") => Ok(Value::U64(self.world.now())),
            ("Clock", "elapsed_us") => Ok(Value::U64(self.world.now())),
            ("Net", "node_id") => Ok(Value::U64(self.world.node_id)),
            ("Net", "http_serve") => {
                let port = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let body = match eval_args.get(1) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "OK",
                };
                let cbody = CString::new(body).unwrap_or_default();
                let bound = unsafe {
                    crate::backend::jit_rt::axiom_net_http_serve_bg(port, cbody.as_ptr())
                };
                Ok(Value::U64(bound))
            }
            ("Net", "http_get") => {
                let host = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "127.0.0.1",
                };
                let port = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(80) as u64;
                let path = match eval_args.get(2) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "/",
                };
                let ch = CString::new(host).unwrap_or_default();
                let cp = CString::new(path).unwrap_or_default();
                let ptr = unsafe {
                    crate::backend::jit_rt::axiom_net_http_get(ch.as_ptr(), port, cp.as_ptr())
                };
                let resp = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
                };
                Ok(Value::Str(resp))
            }
            ("Net", "http_post") => {
                let host = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "127.0.0.1",
                };
                let port = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(80) as u64;
                let path = match eval_args.get(2) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "/",
                };
                let body = match eval_args.get(3) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let ch = CString::new(host).unwrap_or_default();
                let cp = CString::new(path).unwrap_or_default();
                let cb = CString::new(body).unwrap_or_default();
                let ptr = unsafe {
                    crate::backend::jit_rt::axiom_net_http_post(
                        ch.as_ptr(),
                        port,
                        cp.as_ptr(),
                        cb.as_ptr(),
                    )
                };
                let resp = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
                };
                Ok(Value::Str(resp))
            }
            ("Net", "send") if eval_args.len() >= 3 => {
                let dst = eval_args[0].as_i128().unwrap_or(0) as u64;
                let kind = eval_args[1].as_i128().unwrap_or(0) as u64;
                let payload = eval_args[2].as_i128().unwrap_or(0) as u64;
                let msg_id = if let Some(a3) = eval_args.get(3) {
                    a3.as_i128().unwrap_or(0) as u64
                } else {
                    let id = self.world.next_msg_id;
                    self.world.next_msg_id += 1;
                    (self.world.node_id << 32) | id
                };
                self.world.outbox.push(NetMessage {
                    src: self.world.node_id,
                    dst,
                    kind,
                    payload,
                    msg_id,
                });
                Ok(Value::Unit)
            }
            ("Rand", "next_u64") => Ok(Value::U64(self.world.next_u64())),
            ("Rand", "range") if eval_args.len() == 2 => {
                let lo = eval_args[0].as_i128().unwrap_or(0) as u64;
                let hi = eval_args[1].as_i128().unwrap_or(1) as u64;
                let span = hi.saturating_sub(lo).max(1);
                Ok(Value::U64(lo + (self.world.next_u64() % span)))
            }
            ("Console", "print") => {
                let line = eval_args
                    .iter()
                    .map(|v| match v {
                        Value::Str(s) => s.clone(),
                        other => other.display(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                self.world.console_out.push(line);
                Ok(Value::Unit)
            }
            ("AuditLog", "record") => {
                let entry = eval_args
                    .iter()
                    .map(|v| v.display())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.world.audit_log.push(entry);
                Ok(Value::U64(self.world.audit_log.len() as u64))
            }
            (tbl, "insert") if self.tables_def.contains_key(tbl) => {
                let tdef = self.tables_def[tbl].clone();
                let row = if eval_args.len() == 1 {
                    if let Value::Struct(_, fs) = &eval_args[0] {
                        fs.clone()
                    } else {
                        let mut m = BTreeMap::new();
                        if let Some(f0) = tdef.fields.first() {
                            m.insert(f0.name.clone(), eval_args[0].clone());
                        }
                        m
                    }
                } else {
                    let mut m = BTreeMap::new();
                    for (fdef, val) in tdef.fields.iter().zip(eval_args) {
                        m.insert(fdef.name.clone(), val);
                    }
                    m
                };
                let mut row = row;
                for col in &tdef.fields {
                    if let Some(v) = row.remove(&col.name) {
                        let v = self.conform(v, &col.ty);
                        row.insert(col.name.clone(), v);
                    }
                }
                let rows = self.world.tables.entry(tbl.to_string()).or_default();
                let id = rows.len() as u64;
                rows.push(row);
                Ok(Value::Key(tbl.to_string(), id))
            }
            (tbl, "len") if self.tables_def.contains_key(tbl) => {
                let n = self.world.tables.get(tbl).map(|r| r.len()).unwrap_or(0);
                Ok(Value::U64(n as u64))
            }
            (tbl, "reserve") if self.tables_def.contains_key(tbl) => {
                let cap = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                self.world
                    .tables
                    .entry(tbl.to_string())
                    .or_default()
                    .reserve(cap);
                Ok(Value::Unit)
            }
            (tbl, "fill_seq") if self.tables_def.contains_key(tbl) => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let start = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let tdef = self.tables_def[tbl].clone();
                let mut filled = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let mut row = BTreeMap::new();
                    for col in &tdef.fields {
                        let v = match col.ty {
                            TypeExpr::Str => Value::Str(String::new()),
                            TypeExpr::Bool => Value::Bool(false),
                            _ => self.conform(Value::U64(start + i), &col.ty),
                        };
                        row.insert(col.name.clone(), v);
                    }
                    filled.push(row);
                }
                let rows = self.world.tables.entry(tbl.to_string()).or_default();
                rows.append(&mut filled);
                Ok(Value::Unit)
            }
            ("Gpu", "matmul_f32") | ("Gpu", "matmul_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                // Deterministic reference checksum matching Metal simdgroup_float8x8 kernel
                let mut sum = 0.0f64;
                for i in 0..n {
                    for k in 0..n {
                        let a = (((i + k) % 7) as f32) * 0.25f32;
                        for j in 0..n {
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            sum += (a * b) as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "matmul_f16_relu") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        let v = acc - 0.5f32;
                        if v > 0.0f32 {
                            sum += v as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "matmul_f16_gelu") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let gelu = |x: f32| -> f32 {
                    let u = (0.797_884_6_f32 * (x + 0.044715f32 * x * x * x)).clamp(-10.0, 10.0);
                    0.5 * x * (1.0 + u.tanh())
                };
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        sum += gelu(acc * 0.05 - 1.0) as f64;
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "rmsnorm") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                if n == 0 {
                    return Ok(Value::F64(0.0));
                }
                let mut sq_sum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 13) + 1) as f64 * 0.25;
                    sq_sum += v * v;
                }
                let inv_rms = 1.0 / (sq_sum / (n as f64) + 1e-5).sqrt();
                let mut sum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 13) + 1) as f64 * 0.25;
                    sum += v * inv_rms;
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "mlp_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let gelu = |x: f32| -> f32 {
                    let u = (0.797_884_6_f32 * (x + 0.044715f32 * x * x * x)).clamp(-10.0, 10.0);
                    0.5 * x * (1.0 + u.tanh())
                };
                let mut h = vec![0.0f32; n * n];
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        h[i * n + j] = (gelu(acc * 0.05 - 1.0) * 0.5).clamp(-32.0, 32.0);
                    }
                }
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += h[i * n + k] * b;
                        }
                        let v = acc - 0.5f32;
                        if v > 0.0f32 {
                            sum += v as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "softmax") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                if n == 0 {
                    return Ok(Value::F64(0.0));
                }
                let mut mx = f64::NEG_INFINITY;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    if v > mx {
                        mx = v;
                    }
                }
                let mut denom = 0.0f64;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    denom += (v - mx).exp();
                }
                let mut psum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    psum += (v - mx).exp() / denom;
                }
                Ok(Value::F64(psum))
            }
            ("Gpu", "flash_attention_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let d_dim = 64usize;
                let mut total = 0.0f64;
                for i in 0..n {
                    let mut m_i = -1e30f64;
                    let mut l_i = 0.0f64;
                    let mut o_row = [0.0f64; 64];
                    for j in 0..n {
                        let mut dot = 0.0f64;
                        for d in 0..d_dim {
                            let qv = ((i + d) % 7) as f64 * 0.125;
                            let kv = ((j * 2 + d) % 5) as f64 * 0.125;
                            dot += qv * kv;
                        }
                        let s = dot * 0.125;
                        let m_new = s.max(m_i);
                        let alpha = (m_i - m_new).exp();
                        let beta = (s - m_new).exp();
                        l_i = l_i * alpha + beta;
                        for (d, slot) in o_row.iter_mut().enumerate() {
                            let vv = ((j + d * 3) % 9) as f64 * 0.125;
                            *slot = *slot * alpha + beta * vv;
                        }
                        m_i = m_new;
                    }
                    if l_i > 0.0 {
                        for &ov in &o_row {
                            total += ov / l_i;
                        }
                    }
                }
                Ok(Value::F64(total))
            }
            ("Gpu", "transformer_block_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let res = unsafe { crate::backend::jit_rt::axiom_gpu_transformer_block_f16(n) };
                Ok(Value::F64(res))
            }
            ("Gpu", "gemv_q4_f16") => {
                let rows = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let cols = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let res = unsafe { crate::backend::jit_rt::axiom_gpu_gemv_q4_f16(rows, cols) };
                Ok(Value::F64(res))
            }
            // The capacity changes only the speed of a native program.
            ("Vec", "new_f64" | "with_capacity_f64") => Ok(self.world.new_vec("Vec<f64>")),
            ("Vec", "new_str" | "with_capacity_str") => Ok(self.world.new_vec("Vec<str>")),
            ("Vec", "new_u8" | "with_capacity_u8") => Ok(self.world.new_vec("Vec<u8>")),
            ("Vec", "new_f32" | "with_capacity_f32") => Ok(self.world.new_vec("Vec<f32>")),
            (vec, "new" | "with_capacity") if vec_elem_ty(vec).is_some() => {
                Ok(self.world.new_vec(vec))
            }
            (ty, "new" | "new_str" | "with_capacity" | "with_capacity_str")
                if parse_map_kv_tys(ty).is_some() =>
            {
                let map = self.world.new_map();
                Ok(self.conform(map, &TypeExpr::Named(ty.to_string())))
            }
            (ty, "new") if parse_channel_elem_ty(ty).is_some() => {
                let chan = self.world.new_chan();
                Ok(self.conform(chan, &TypeExpr::Named(ty.to_string())))
            }
            ("Task", "join_all") => self.join_all().map(|()| Value::Unit),
            ("StrBuf", "new") => Ok(self.world.new_strbuf(0)),
            ("StrBuf", "with_capacity") => {
                let cap = eval_args
                    .first()
                    .and_then(|v| v.as_i128())
                    .unwrap_or(0)
                    .max(0) as usize;
                Ok(self.world.new_strbuf(cap))
            }
            ("Tensor", "zeros") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_zeros(r, c) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "fill") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let val = eval_args.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_fill(r, c, val) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "arange") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_arange(r, c) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "load_gguf") => {
                let path = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let cp = CString::new(path).unwrap_or_default();
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_load_gguf(cp.as_ptr()) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Arena", "freed_bytes") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_arena_freed_bytes()
            })),
            ("Mem", "live_allocs") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_mem_live_allocs()
            })),
            ("Mem", "freed_allocs") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_mem_freed_allocs()
            })),
            _ => {
                if let Some(Value::VecHandle(vid)) = env.get(receiver).cloned() {
                    let vec =
                        self.world.vecs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                    return match method {
                        "push" => {
                            vec.push(word_elem("Vec", eval_args.first())?);
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = *vec.get(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec index {} out of bounds (len={})",
                                    idx,
                                    vec.len()
                                ))
                            })?;
                            Ok(Value::U64(val))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = word_elem("Vec", eval_args.get(1))?;
                            let vlen = vec.len();
                            let slot = vec.get_mut(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec set index {} out of bounds (len={})",
                                    idx, vlen
                                ))
                            })?;
                            *slot = val;
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "pop" => Ok(Value::U64(vec.pop().unwrap_or(0))),
                        "sort" => {
                            vec.sort_unstable();
                            Ok(Value::Unit)
                        }
                        "reverse" => {
                            vec.reverse();
                            Ok(Value::Unit)
                        }
                        "clear" => {
                            vec.clear();
                            Ok(Value::Unit)
                        }
                        "contains" => {
                            let needle = word_elem("Vec", eval_args.first())?;
                            Ok(Value::Bool(vec.contains(&needle)))
                        }
                        "slice" => {
                            let s = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let e = eval_args
                                .get(1)
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let sliced = if s < vec.len() && s < e {
                                vec[s..e.min(vec.len())].to_vec()
                            } else {
                                Vec::new()
                            };
                            Ok(self.world.stage_vec(sliced, false))
                        }
                        "sum" => Ok(Value::U64(vec.iter().copied().fold(0, u64::wrapping_add))),
                        "bytes" => Ok(Value::U64((vec.len() * 8) as u64)),
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::MapHandle(mid)) = env.get(receiver).cloned() {
                    if method == "keys" {
                        let keys: Vec<MapKey> = self
                            .world
                            .maps
                            .get(mid)
                            .ok_or_else(|| RuntimeFault::RuntimeError("invalid Map handle".into()))?
                            .keys()
                            .cloned()
                            .collect();
                        if matches!(keys.first(), Some(MapKey::Str(_))) {
                            let id = self.world.vec_strs.len();
                            self.world.vec_strs.push(
                                keys.into_iter()
                                    .map(|k| match k {
                                        MapKey::Str(s) => s,
                                        MapKey::Int(n) => n.to_string(),
                                    })
                                    .collect(),
                            );
                            return Ok(Value::VecStrHandle(id));
                        } else {
                            let id = self.world.vecs.len();
                            self.world.vecs.push(
                                keys.into_iter()
                                    .map(|k| match k {
                                        MapKey::Int(n) => n,
                                        MapKey::Str(_) => 0,
                                    })
                                    .collect(),
                            );
                            return Ok(Value::VecHandle(id));
                        }
                    }
                    if method == "values" {
                        let vals: Vec<Value> = self
                            .world
                            .maps
                            .get(mid)
                            .ok_or_else(|| RuntimeFault::RuntimeError("invalid Map handle".into()))?
                            .values()
                            .cloned()
                            .collect();
                        return match vals.first() {
                            Some(Value::Str(_)) => {
                                let id = self.world.vec_strs.len();
                                self.world.vec_strs.push(
                                    vals.into_iter()
                                        .map(|v| match v {
                                            Value::Str(s) => s,
                                            other => other.display(),
                                        })
                                        .collect(),
                                );
                                Ok(Value::VecStrHandle(id))
                            }
                            Some(Value::F64(_)) => {
                                let id = self.world.vec_f64s.len();
                                self.world.vec_f64s.push(
                                    vals.into_iter()
                                        .map(|v| v.as_f64().unwrap_or(0.0))
                                        .collect(),
                                );
                                Ok(Value::VecF64Handle(id))
                            }
                            _ => {
                                let id = self.world.vecs.len();
                                self.world.vecs.push(
                                    vals.into_iter()
                                        .map(|v| v.as_i128().unwrap_or(0) as u64)
                                        .collect(),
                                );
                                Ok(Value::VecHandle(id))
                            }
                        };
                    }
                    let map =
                        self.world.maps.get_mut(mid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Map handle".into())
                        })?;
                    let mut args = eval_args.into_iter();
                    let mut key = || MapKey::new(args.next().unwrap_or(Value::Unit));
                    return match method {
                        "set" => {
                            let k = key()?;
                            map.insert(k, args.next().unwrap_or(Value::U64(0)));
                            Ok(Value::Unit)
                        }
                        "get" => {
                            let stored = map.get(&key()?).cloned();
                            Ok(self.world.element(Container::Map(mid), stored))
                        }
                        "get_or" => {
                            let k = key()?;
                            let def = args.next().unwrap_or(Value::U64(0));
                            Ok(map.get(&k).cloned().unwrap_or(def))
                        }
                        "clear" => {
                            map.clear();
                            Ok(Value::Unit)
                        }
                        "has" => Ok(Value::Bool(map.contains_key(&key()?))),
                        "len" => Ok(Value::U64(map.len() as u64)),
                        "reserve" => Ok(Value::Unit),
                        "remove" => Ok(Value::Bool(map.remove(&key()?).is_some())),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Map method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecF64Handle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_f64s.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            vec.push(float_elem("Vec<f64>", eval_args.first())?);
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(Value::F64(*vec.get(idx).unwrap_or(&0.0)))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let v = float_elem("Vec<f64>", eval_args.get(1))?;
                            if let Some(slot) = vec.get_mut(idx) {
                                *slot = v;
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "sort" => {
                            vec.sort_by(|a, b| a.total_cmp(b));
                            Ok(Value::Unit)
                        }
                        "reverse" => {
                            vec.reverse();
                            Ok(Value::Unit)
                        }
                        "clear" => {
                            vec.clear();
                            Ok(Value::Unit)
                        }
                        "contains" => {
                            let needle = float_elem("Vec<f64>", eval_args.first())?;
                            Ok(Value::Bool(vec.contains(&needle)))
                        }
                        "slice" => {
                            let s = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let e = eval_args
                                .get(1)
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let sliced = if s < vec.len() && s < e {
                                vec[s..e.min(vec.len())].to_vec()
                            } else {
                                Vec::new()
                            };
                            let id = self.world.vec_f64s.len();
                            self.world.vec_f64s.push(sliced);
                            Ok(Value::VecF64Handle(id))
                        }
                        "sum" => Ok(Value::F64(vec.iter().copied().sum())),
                        "bytes" => Ok(Value::U64((vec.len() * 8) as u64)),
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<f64> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecU8Handle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_u8s.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<u8> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            vec.push(word_elem("Vec<u8>", eval_args.first())? as u8);
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = *vec.get(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec<u8> index {} out of bounds (len={})",
                                    idx,
                                    vec.len()
                                ))
                            })?;
                            Ok(Value::U64(val as u64))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = word_elem("Vec<u8>", eval_args.get(1))? as u8;
                            let vlen = vec.len();
                            let slot = vec.get_mut(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec<u8> set index {} out of bounds (len={})",
                                    idx, vlen
                                ))
                            })?;
                            *slot = val;
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "pop" => Ok(Value::U64(vec.pop().unwrap_or(0) as u64)),
                        "__freeze_utf8" | "__copy_utf8" => {
                            let bytes = if method == "__freeze_utf8" {
                                std::mem::take(vec)
                            } else {
                                vec.clone()
                            };
                            String::from_utf8(bytes)
                                .map(Value::Str)
                                .map_err(|_| RuntimeFault::RuntimeError("invalid UTF-8".into()))
                        }
                        "sum" => Ok(Value::U64(vec.iter().map(|&b| b as u64).sum())),
                        "bytes" => Ok(Value::U64(vec.len() as u64)),
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<u8> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecF32Handle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_f32s.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f32> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            vec.push(float_elem("Vec<f32>", eval_args.first())? as f32);
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = *vec.get(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec<f32> index {} out of bounds (len={})",
                                    idx,
                                    vec.len()
                                ))
                            })?;
                            Ok(Value::F64(val as f64))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = float_elem("Vec<f32>", eval_args.get(1))?;
                            let vlen = vec.len();
                            let slot = vec.get_mut(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec<f32> set index {} out of bounds (len={})",
                                    idx, vlen
                                ))
                            })?;
                            *slot = val as f32;
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "pop" => Ok(Value::F64(vec.pop().unwrap_or(0.0) as f64)),
                        "sum" => Ok(Value::F64(vec.iter().map(|&x| x as f64).sum())),
                        "bytes" => Ok(Value::U64((vec.len() * 4) as u64)),
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<f32> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecStrHandle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_strs.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            vec.push(str_elem(eval_args.first())?.clone());
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(Value::Str(vec.get(idx).cloned().unwrap_or_default()))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let s = str_elem(eval_args.get(1))?.clone();
                            if let Some(slot) = vec.get_mut(idx) {
                                *slot = s;
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "sort" => {
                            vec.sort();
                            Ok(Value::Unit)
                        }
                        "reverse" => {
                            vec.reverse();
                            Ok(Value::Unit)
                        }
                        "clear" => {
                            vec.clear();
                            Ok(Value::Unit)
                        }
                        "contains" => {
                            let needle = str_elem(eval_args.first())?;
                            Ok(Value::Bool(vec.contains(needle)))
                        }
                        "slice" => {
                            let s = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let e = eval_args
                                .get(1)
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .max(0) as usize;
                            let sliced = if s < vec.len() && s < e {
                                vec[s..e.min(vec.len())].to_vec()
                            } else {
                                Vec::new()
                            };
                            let id = self.world.vec_strs.len();
                            self.world.vec_strs.push(sliced);
                            Ok(Value::VecStrHandle(id))
                        }
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<str> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecStructHandle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_structs.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            if let Some(v) = eval_args.first() {
                                vec.push(v.clone());
                            }
                            Ok(Value::Unit)
                        }
                        "reserve" => {
                            let cap = eval_args
                                .first()
                                .and_then(|x| x.as_i128())
                                .unwrap_or(0)
                                .clamp(0, 16_777_216)
                                as usize;
                            if cap > vec.len() {
                                vec.reserve(cap - vec.len());
                            }
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(vec.get(idx).cloned().unwrap_or(Value::Unit))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            if let Some(v) = eval_args.get(1) {
                                if let Some(slot) = vec.get_mut(idx) {
                                    *slot = v.clone();
                                }
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<struct> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::StrBufHandle(id)) = env.get(receiver).cloned() {
                    let sb = self.world.strbufs.get_mut(id).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid StrBuf handle".into())
                    })?;
                    return match method {
                        "push_str" => {
                            if let Some(Value::Str(s)) = eval_args.first() {
                                sb.push_str(s);
                            }
                            Ok(Value::Unit)
                        }
                        "push_slice" => {
                            if let (Some(Value::Str(s)), Some(st), Some(en)) =
                                (eval_args.first(), eval_args.get(1), eval_args.get(2))
                            {
                                let a = st.as_i128().unwrap_or(0).max(0) as usize;
                                let b = en.as_i128().unwrap_or(0).max(0) as usize;
                                let bytes = s.as_bytes();
                                if a < bytes.len() && b > a {
                                    sb.push_str(&String::from_utf8_lossy(
                                        &bytes[a..b.min(bytes.len())],
                                    ));
                                }
                            }
                            Ok(Value::Unit)
                        }
                        "push_byte" => {
                            let b = (eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0)
                                as u64
                                & 0xff) as u8;
                            sb.push(b as char);
                            Ok(Value::Unit)
                        }
                        "push_u64" => {
                            let v = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            sb.push_str(&v.to_string());
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(sb.len() as u64)),
                        "clear" => {
                            sb.clear();
                            Ok(Value::Unit)
                        }
                        "as_str" => Ok(Value::Str(sb.clone())),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown StrBuf method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::ChanHandle(cid)) = env.get(receiver).cloned() {
                    if method == "recv" {
                        self.wait_for_message(cid)?;
                    }
                    let q = self.world.chans.get_mut(cid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Channel handle".into())
                    })?;
                    return match method {
                        "send" => {
                            let v = eval_args.first().cloned().unwrap_or(Value::U64(0));
                            q.push_back(v);
                            Ok(Value::Unit)
                        }
                        "recv" => {
                            let sent = q.pop_front();
                            Ok(self.world.element(Container::Chan(cid), sent))
                        }
                        "len" => Ok(Value::U64(q.len() as u64)),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Channel method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::TensorPtr(tp)) = env.get(receiver).cloned() {
                    let p = tp as *mut c_void;
                    return match method {
                        "rows" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_rows(p)
                        })),
                        "cols" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_cols(p)
                        })),
                        "get" => {
                            let r = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let c = eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::F64(unsafe {
                                crate::backend::jit_rt::axiom_tensor_get(p, r, c)
                            }))
                        }
                        "set" => {
                            let r = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let c = eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let val = eval_args.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0);
                            unsafe { crate::backend::jit_rt::axiom_tensor_set(p, r, c, val) };
                            Ok(Value::Unit)
                        }
                        "sum" => Ok(Value::F64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_sum(p)
                        })),
                        "add" => {
                            let b = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_add(p, b) as usize
                            }))
                        }
                        "matmul" => {
                            let b = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_matmul(p, b) as usize
                            }))
                        }
                        "gelu" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_gelu(p) as usize
                        })),
                        "softmax" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_softmax(p) as usize
                        })),
                        "rmsnorm" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_rmsnorm(p) as usize
                        })),
                        "mse_loss" => {
                            let tgt = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::F64(unsafe {
                                crate::backend::jit_rt::axiom_tensor_mse_loss(p, tgt)
                            }))
                        }
                        "backward_mse" => {
                            let tgt = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_backward_mse(p, tgt) as usize
                            }))
                        }
                        "linear_backward_w" => {
                            let dy = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_linear_backward_w(p, dy)
                                    as usize
                            }))
                        }
                        "sgd_step" => {
                            let g = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            let lr = eval_args.get(1).and_then(|x| x.as_f64()).unwrap_or(0.01);
                            unsafe { crate::backend::jit_rt::axiom_tensor_sgd_step(p, g, lr) };
                            Ok(Value::Unit)
                        }
                        "save_gguf" => {
                            let path = match eval_args.first() {
                                Some(Value::Str(s)) => s.as_str(),
                                _ => "",
                            };
                            let cp = CString::new(path).unwrap_or_default();
                            let ok = unsafe {
                                crate::backend::jit_rt::axiom_tensor_save_gguf(p, cp.as_ptr())
                            };
                            Ok(Value::Bool(ok != 0))
                        }
                        "quantize_q4" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_quantize_q4(p) as usize
                        })),
                        "matmul_q4" => {
                            let xp = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_matmul_q4(p, xp) as usize
                            }))
                        }
                        "transpose" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_transpose(p) as usize
                        })),
                        "silu" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_silu(p) as usize
                        })),
                        "rope" => {
                            let pos =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_rope(p, pos) as usize
                            }))
                        }
                        "argmax" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_argmax(p)
                        })),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Tensor method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(recv_val) = env.get(receiver).cloned() {
                    let tname = match &recv_val {
                        Value::Struct(n, _) | Value::Variant(n, _, _) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(tn) = tname {
                        let mangled = format!("{}__{}", tn, method);
                        let fallback_mangled = tn
                            .split('<')
                            .next()
                            .filter(|b| *b != tn.as_str())
                            .map(|b| format!("{}__{}", b, method));
                        let target_fn_name = if self.fns.contains_key(&mangled) {
                            Some(mangled)
                        } else {
                            fallback_mangled.filter(|k| self.fns.contains_key(k))
                        };
                        if let Some(fn_key) = target_fn_name {
                            let has_self = self.fns.get(&fn_key).is_some_and(|fd| {
                                fd.params.first().is_some_and(|p| p.name == "self")
                            });
                            if has_self {
                                let mut cargs = Vec::with_capacity(1 + eval_args.len());
                                cargs.push(recv_val);
                                cargs.extend(eval_args);
                                let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
                                for (idx, a) in args.iter().enumerate() {
                                    if a.mode == ParamMode::Mut {
                                        if let Some((root, fields)) = extract_mut_target(&a.expr) {
                                            mut_targets.push((idx + 1, root, fields));
                                        }
                                    }
                                }
                                let res = self.call_fn(&fn_key, &mut cargs)?;
                                if self.fns.get(&fn_key).is_some_and(|fd| {
                                    fd.params.first().is_some_and(|p| p.mode == ParamMode::Mut)
                                }) {
                                    env.insert(receiver.to_string(), cargs[0].clone());
                                }
                                for (idx, root, fields) in mut_targets {
                                    write_back_mut_target(env, &root, &fields, cargs[idx].clone());
                                }
                                return Ok(res);
                            }
                        }
                    }
                }
                let static_key = format!("{}__{}", receiver, method);
                if self
                    .fns
                    .get(&static_key)
                    .is_some_and(|fd| fd.params.first().is_none_or(|p| p.name != "self"))
                {
                    let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
                    for (idx, a) in args.iter().enumerate() {
                        if a.mode == ParamMode::Mut {
                            if let Some((root, fields)) = extract_mut_target(&a.expr) {
                                mut_targets.push((idx, root, fields));
                            }
                        }
                    }
                    let res = self.call_fn(&static_key, &mut eval_args)?;
                    for (idx, root, fields) in mut_targets {
                        write_back_mut_target(env, &root, &fields, eval_args[idx].clone());
                    }
                    return Ok(res);
                }
                // Dynamic Algebraic Effect Handler dispatch!
                let matched_arm = self.handlers.iter().rev().find_map(|(eff, arms)| {
                    if eff == receiver {
                        arms.iter().find(|a| a.op_name == method).cloned()
                    } else {
                        None
                    }
                });
                if let Some(arm) = matched_arm {
                    let mut arm_env = env.clone();
                    let (param_tys, ret_ty) = match self.types.effect_op(receiver, method) {
                        Some(op) => (
                            op.params.iter().map(|p| p.ty.clone()).collect(),
                            Some(op.ret_ty.clone()),
                        ),
                        None => (Vec::new(), None),
                    };
                    for (i, (pname, val)) in arm.params.iter().zip(eval_args).enumerate() {
                        let val = self.conform_opt(val, param_tys.get(i));
                        arm_env.insert(pname.clone(), val);
                    }
                    let v = self.eval_own_body(&arm.body, &mut arm_env, old_env, old_tables)?;
                    return Ok(self.conform_opt(v, ret_ty.as_ref()));
                }
                Err(RuntimeFault::RuntimeError(format!(
                    "unsupported method call '{}.{}'",
                    receiver, method
                )))
            }
        }
    }
}
