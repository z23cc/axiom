//! Ranges, and the pipelines (`map`, `filter`, `fold`, ...) over ranges and vectors.

use super::*;
use crate::verify::expr_ty::{
    closure_sig, fold_ty, is_pipeline_method, pipeline_elem_ty, pipeline_ty, range_var_ty,
};

/// What a pipeline can give: values that nothing has to free.
fn is_plain(ty: &TypeExpr) -> bool {
    ty.is_numeric() || matches!(ty, TypeExpr::Bool | TypeExpr::Key(_) | TypeExpr::Unit)
}

impl Checker<'_> {
    /// The type of the values of `start..end`.
    pub(super) fn check_range(
        &mut self,
        start: &Expr,
        end: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let bounds = [start, end];
        let [start, end] = bounds.map(|bound| {
            let expected = Some(&TypeExpr::U64);
            let ty = self.check_expr(bound, f, active_tier, env, expected, in_contract);
            let ty = self.resolve_alias(&ty).clone();
            if !matches!(ty, TypeExpr::U64 | TypeExpr::I64) {
                let ty = ty.display();
                let message = format!("the bounds of a range must be u64 or i64, found {ty}");
                self.error("TYPE_MISMATCH", &f.name, bound.span(), message, vec![]);
            }
            ty
        });
        match (&start, &end) {
            (TypeExpr::U64, TypeExpr::I64) => self.require_signed(bounds[0], f, env),
            (TypeExpr::I64, TypeExpr::U64) => self.require_signed(bounds[1], f, env),
            _ => {}
        }
        range_var_ty(&start, &end)
    }

    /// The type of `e`. A pipeline whose values do not fit in a `Vec` is only right where nothing
    /// keeps them: before another step of it, in `for`, or as a statement. These places call
    /// `check_expr_or_pipeline`.
    pub(super) fn check_expr(
        &mut self,
        e: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        let around = self.enter_blocks(e);
        let ty = self.check_expr_or_pipeline(e, f, active_tier, env, expected, in_contract);
        self.in_transit = around;
        self.check_dropped(e, &ty, f, env);
        let wanted = expected.map(|ty| match self.resolve_alias(ty) {
            TypeExpr::Tainted(inner) => self.resolve_alias(inner),
            ty => ty,
        });
        if wanted == Some(&TypeExpr::I64) && self.resolve_alias(&ty) == &TypeExpr::U64 {
            self.require_signed(e, f, env);
            return TypeExpr::I64;
        }
        match pipeline_elem_ty(&ty) {
            None => ty,
            Some(elem) if crate::verify::expr_ty::word_elem(&elem) => ty,
            Some(elem) => {
                let elem = elem.display();
                self.error(
                    "TYPE_MISMATCH",
                    &f.name,
                    e.span(),
                    format!("a `Vec` made by a pipeline holds u64, i64, bool or a key, but this one gives {elem}"),
                    vec!["end the pipeline with `sum`, `count`, `fold` or a `for` loop".into()],
                );
                pipeline_ty(&TypeExpr::U64)
            }
        }
    }

    /// The type of `method` of a pipeline that gives values of type `elem`, or `None` if it is not
    /// a method of pipelines.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_pipeline_method(
        &mut self,
        elem: &TypeExpr,
        method: &str,
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> Option<TypeExpr> {
        let (ty, wrong) = match (method, args) {
            ("map", [step]) => {
                let params = [elem.clone()];
                let ret =
                    self.returned_by((step, method), params, f, active_tier, env, in_contract);
                let ret = ret.unwrap_or(TypeExpr::U64);
                if is_plain(&ret) {
                    (pipeline_ty(&ret), None)
                } else {
                    let ret = ret.display();
                    let wrong = format!(
                        "a pipeline gives numbers, bools or keys, but this closure returns {ret}"
                    );
                    (pipeline_ty(&TypeExpr::U64), Some(wrong))
                }
            }
            ("filter" | "any" | "all" | "find", [step]) => {
                let params = [elem.clone()];
                let ret =
                    self.returned_by((step, method), params, f, active_tier, env, in_contract);
                let ty = match method {
                    "filter" => self.types.kept_pipeline(elem),
                    "find" => TypeExpr::I64,
                    _ => TypeExpr::Bool,
                };
                let wrong = match ret {
                    Some(ret) if ret != TypeExpr::Bool => {
                        let ret = ret.display();
                        Some(format!(
                            "`{method}` needs a closure that returns bool, but this one returns {ret}"
                        ))
                    }
                    _ if method == "find" && !matches!(elem, TypeExpr::U64 | TypeExpr::I64) => {
                        let elem = elem.display();
                        Some(format!(
                            "`find` gives an i64, but this pipeline gives {elem}. Use `any` or `filter` instead"
                        ))
                    }
                    _ => None,
                };
                (ty, wrong)
            }
            ("fold", [init, step]) => {
                let init = self.check_expr(&init.expr, f, active_tier, env, None, in_contract);
                let init = self.resolve_alias(&init).clone();
                let (reported, holes) = (self.diagnostics.len(), self.holes.len());
                let acc = fold_ty(init.clone(), |acc| {
                    // This runs again if the type of `init` was too narrow.
                    self.diagnostics.truncate(reported);
                    self.holes.truncate(holes);
                    let params = [acc.clone(), elem.clone()];
                    let ret =
                        self.returned_by((step, method), params, f, active_tier, env, in_contract);
                    ret.unwrap_or_else(|| acc.clone())
                });
                let init_name = init.display();
                match acc {
                    Ok(acc) if is_plain(&acc) => (acc, None),
                    Ok(_) => {
                        let wrong = format!(
                            "`fold` makes a number, a bool or a key, but starts with {init_name}"
                        );
                        (init, Some(wrong))
                    }
                    Err(ret) => {
                        let ret = ret.display();
                        let wrong = format!(
                            "`fold` starts with {init_name}, but its closure returns {ret}"
                        );
                        (init, Some(wrong))
                    }
                }
            }
            ("sum", []) => {
                let wrong = (!elem.is_numeric()).then(|| {
                    let elem = elem.display();
                    format!("`sum` adds numbers, but this pipeline gives {elem}")
                });
                (elem.clone(), wrong)
            }
            ("count", []) => (TypeExpr::U64, None),
            ("collect", []) => (self.types.kept_pipeline(elem), None),
            _ if is_pipeline_method(method) => {
                let form = match method {
                    "fold" => "(init, |acc, x| ...)",
                    "sum" | "count" | "collect" => "()",
                    _ => "(|x| ...)",
                };
                self.error(
                    "ARG_COUNT_MISMATCH",
                    &f.name,
                    span,
                    format!(
                        "a pipeline needs `{method}{form}`, found {} arguments",
                        args.len()
                    ),
                    vec![],
                );
                return Some(match method {
                    "map" | "filter" | "collect" => pipeline_ty(&TypeExpr::U64),
                    "any" | "all" => TypeExpr::Bool,
                    "find" => TypeExpr::I64,
                    _ => TypeExpr::U64,
                });
            }
            _ => return None,
        };
        if let Some(wrong) = wrong {
            let at = args.last().map_or(span, |step| step.expr.span());
            self.error("TYPE_MISMATCH", &f.name, at, wrong, vec![]);
        }
        Some(ty)
    }

    /// The type that the closure `step` of `method` returns for parameters of types `params`.
    fn returned_by<const N: usize>(
        &mut self,
        (step, method): (&CallArg, &str),
        params: [TypeExpr; N],
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> Option<TypeExpr> {
        let span = step.expr.span();
        let place = format!("`{method}`");
        let place = (place.as_str(), &[][..]);
        let is_fn = |name: &String| !env.contains_key(name) && self.fns.contains_key(name);
        let in_variable = matches!(&step.expr, Expr::Var(name, _) if !is_fn(name));
        let ret = match step.expr.as_closure::<N>().filter(|_| !in_variable) {
            Some((names, body)) => {
                let mut env = self.captured_env(env);
                for (name, ty) in names.iter().zip(params) {
                    let owned = !self.is_owned_heap_handle_ty(&ty);
                    let param = self.new_var(ty, false, false, owned);
                    self.bind(&mut env, name, param, f, span);
                }
                let (ret, facts) =
                    self.check_closure_body(&body, f, active_tier, env, None, in_contract);
                self.check_callback(("this closure", &facts), place, f, span);
                ret
            }
            None => {
                let closure = match &step.expr {
                    Expr::Var(name, _) => env.get(name).cloned().map(|var| (name, var)),
                    _ => None,
                };
                let env = &mut env.clone();
                let ty = self.check_expr(&step.expr, f, active_tier, env, None, in_contract);
                let sig = closure_sig(&ty).filter(|(takes, _)| in_variable && takes.len() == N);
                let Some((takes, mut ret)) = sig else {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        span,
                        format!("this step of a pipeline needs a closure with {N} parameter(s)"),
                        vec![],
                    );
                    return None;
                };
                let mut all = params.iter().zip(&takes);
                if let Some((given, takes)) = all.find(|(ty, to)| !self.type_assignable(ty, to)) {
                    let (given, takes) = (given.display(), takes.display());
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        span,
                        format!(
                            "the closure in this variable takes {takes}, but this step gives it {given}"
                        ),
                        vec!["write the closure in the call, not in a variable".into()],
                    );
                    return None;
                }
                if let Some((name, var)) = closure {
                    match &var.ty {
                        TypeExpr::Fn { uses, .. } => {
                            let facts = self.facts_of_signature(uses);
                            let callback = format!("function '{name}'");
                            self.check_callback((&callback, &facts), place, f, span);
                        }
                        _ => {
                            let closure = (name.as_str(), var.binding_id);
                            let gets = params.map(|ty| (ty, false));
                            let found = self.check_closure_callback(
                                closure,
                                &gets,
                                place,
                                f,
                                active_tier,
                                span,
                            );
                            ret = found.map_or(ret, |run| run.ret);
                        }
                    }
                }
                ret
            }
        };
        Some(self.resolve_alias(&ret).clone())
    }
}
