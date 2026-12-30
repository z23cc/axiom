//! The stages of a pipeline: `v.map(..)`, `v.filter(..)`, `v.fold(..)` and the other ones.
//! Every item that a stage takes uses fuel, because a `Range` has no memory that limits it.

use super::*;
use crate::opt::mono::merged_stage;

/// What a stage calls for each item.
enum Callable {
    Fn(String),
    Closure(Vec<String>, Box<Expr>, Scope),
}

/// A value that a stage gives to the next one. `lower_tries_and_ranges` makes a loop of every
/// pipeline whose values are no `u64`.
fn stage_item(value: Value) -> Result<Value, RuntimeFault> {
    let item = match &value {
        Value::Unit => Some(0),
        value => value.as_i128().and_then(|n| u64::try_from(n).ok()),
    };
    item.map(Value::U64).ok_or_else(|| {
        let value = value.display();
        RuntimeFault::RuntimeError(format!("a pipeline cannot keep {value} in a `Vec` of u64"))
    })
}

impl Interpreter<'_> {
    /// Runs `method` if it is a stage. `receiver` is the vector, if the program has one.
    #[inline(never)]
    pub(super) fn eval_stage(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Option<Value>, RuntimeFault> {
        let (method, merged) = merged_stage(method);
        if let ("Range", "new", [lo, hi]) = (receiver, method, args) {
            let lo = stage_item(self.eval_expr(&lo.expr, env)?)?;
            let hi = stage_item(self.eval_expr(&hi.expr, env)?)?;
            let numbers = |v: Value| v.as_i128().unwrap_or(0) as u64;
            let range = Vector::range(numbers(lo), numbers(hi));
            return Ok(Some(self.world.new_stage(range)));
        }
        let Some(Value::VecHandle(id)) = env.get(receiver) else {
            return Ok(None);
        };
        let id = *id;
        if !matches!(
            method,
            "map" | "filter" | "fold" | "count" | "collect" | "any" | "all" | "find"
        ) {
            return Ok(None);
        }
        if method == "count" {
            return Ok(Some(Value::U64(self.world.vecs[id].len() as u64)));
        }
        let mut acc = Value::U64(0);
        if let ("fold", Some(init)) = (method, args.first()) {
            acc = stage_item(self.eval_expr(&init.expr, env)?)?;
        }
        let call = match method {
            "collect" => None,
            "fold" => Some(self.callable(args.get(1), env)?),
            _ => Some(self.callable(args.first(), env)?),
        };
        // `init` can give the variable another vector.
        let id = match env.get(receiver) {
            Some(Value::VecHandle(id)) => *id,
            _ => id,
        };
        let items = self.world.vecs[id].clone();
        let mut out = Vec::new();
        for nth in 0.. {
            let Some(item) = items.at(nth) else { break };
            self.tick()?;
            let Some(call) = &call else {
                out.push(item);
                continue;
            };
            if method == "fold" {
                acc = stage_item(self.call_stage(call, [acc, item])?)?;
                continue;
            }
            let result = self.call_stage(call, [item.clone()])?;
            if method == "map" {
                out.push(stage_item(result)?);
                continue;
            }
            let holds = matches!(result, Value::Bool(true));
            match method {
                "filter" if holds => out.push(item),
                "any" if holds => return Ok(Some(Value::Bool(true))),
                "all" if !holds => return Ok(Some(Value::Bool(false))),
                "find" if holds => {
                    let found = item.as_i128().unwrap_or(0) as i64;
                    return Ok(Some(Value::I64(found)));
                }
                _ => {}
            }
        }
        Ok(Some(match method {
            "fold" => acc,
            "any" => Value::Bool(false),
            "all" => Value::Bool(true),
            "find" => Value::I64(-1),
            _ => {
                let out = Vector::holding(items.elem(), &out)?.into_stage(merged);
                if merged {
                    self.world.new_stage(out)
                } else {
                    self.world.new_vec(out)
                }
            }
        }))
    }

    fn callable(
        &mut self,
        arg: Option<&CallArg>,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Callable, RuntimeFault> {
        let arg = arg.map(|arg| &arg.expr);
        if let Some(Expr::Closure { params, body, .. }) = arg {
            let captured = self.scope(env);
            return Ok(Callable::Closure(params.clone(), body.clone(), captured));
        }
        let value = arg.map(|arg| self.eval_expr(arg, env)).transpose()?;
        match value {
            Some(Value::ClosureVal(params, body, captured)) => Ok(Callable::Closure(
                params,
                body,
                Arc::unwrap_or_clone(captured),
            )),
            Some(Value::FnRef(name)) => Ok(Callable::Fn(name)),
            _ => Err(RuntimeFault::RuntimeError(
                "a stage of a pipeline expects a function".into(),
            )),
        }
    }

    fn call_stage<const N: usize>(
        &mut self,
        call: &Callable,
        mut args: [Value; N],
    ) -> Result<Value, RuntimeFault> {
        match call {
            Callable::Fn(name) => self.call_fn(name, &mut args),
            Callable::Closure(params, body, captured) => {
                self.eval_in(body, captured.clone(), params.iter().cloned().zip(args))
            }
        }
    }
}
