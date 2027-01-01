use super::super::*;
use crate::verify::expr_ty::{callback_gets, is_open, next_param};

impl Checker<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_match_expr(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
        discarded: bool,
    ) -> TypeExpr {
        let sty = self.check_expr(scrutinee, f, active_tier, env, None, in_contract);
        let base_env = env.clone();
        let mut base = self.moves.clone();
        let mut paths = Vec::new();
        let mut arm_ty: Option<TypeExpr> = None;
        let mut unsigned = Vec::new();
        let clean = self.types.untainted(&sty).cloned();
        self.check_match_coverage(
            scrutinee,
            clean.as_ref().unwrap_or(&sty),
            arms,
            f,
            span,
            env,
        );
        for arm in arms {
            let mut arm_env = base_env.clone();
            self.moves = base.clone();
            if !base.pending.is_empty() {
                let selected = match (scrutinee.transparent(), &arm.pattern) {
                    (_, Pattern::Wildcard | Pattern::Bind(_)) => Some(true),
                    (Expr::BoolLit(b, _), Pattern::Bool(p)) => Some(b == p),
                    (Expr::IntLit(n, _), Pattern::Int(p)) => Some(n == p),
                    (Expr::StrLit(s, _), Pattern::Str(p)) => Some(s == p),
                    _ => None,
                };
                if selected == Some(false) {
                    self.moves.pending.clear();
                } else if selected == Some(true) && arm.guard.is_none() {
                    base.pending.clear();
                }
            }
            let first_bound = self.next_binding_id;
            let matched = Matched {
                value: scrutinee,
                env: &base_env,
                guessed: Self::is_guess(scrutinee, &base_env),
                unwritten_elems: self.has_unwritten_elems(scrutinee, &base_env),
                tainted: false,
                guarded: arm.guard.is_some(),
            };
            self.check_pattern(&arm.pattern, &sty, &matched, f, arm.span, &mut arm_env);
            self.note_borrow(first_bound..self.next_binding_id, scrutinee, &base_env);
            if let Some(ref g) = arm.guard {
                let gty = self.check_expr(
                    g,
                    f,
                    active_tier,
                    &mut arm_env,
                    Some(&TypeExpr::Bool),
                    in_contract,
                );
                if gty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        g.span(),
                        format!("match guard must be bool, found {}", gty.display()),
                        self.unlabel_advice(&gty),
                    );
                }
                self.moves.on_condition(g, true);
            }
            let t = self.check_expr(
                &arm.body,
                f,
                active_tier,
                &mut arm_env,
                expected,
                in_contract,
            );
            let arm_diverges = Self::expr_always_terminates(&arm.body);
            if !discarded && !arm_diverges && self.is_owned_heap_handle_ty(&t) {
                if Self::moves_out_of_variant(arm) {
                    // The field takes the rest of the variant with it.
                    let goes = Goes::To("out of its owner in this match arm");
                    self.take_value(scrutinee, &sty, goes, f, &mut base_env.clone());
                    self.sync_env_moved(&mut arm_env);
                } else {
                    self.leave_branch(&arm.body, &t, "from this match arm", f, &mut arm_env);
                }
            }
            if !discarded && !arm_diverges {
                let ends = (first_bound, Some(scrutinee));
                self.check_closure_outlives(&arm.body, &t, ends, f, &arm_env);
            }
            let is_borrowed =
                !Self::moves_out_of_variant(arm) && self.is_borrowed(&arm.body, &arm_env);
            self.note_tail(&arm.body, is_borrowed, first_bound, &arm_env);
            if !expr_always_leaves(&arm.body) {
                self.moves
                    .state_alias(StateAlias::BranchResult(span.place()), &arm.body, &arm_env);
                paths.push(std::mem::take(&mut self.moves));
            }
            if !discarded && !arm_diverges {
                // Seed the join once. Later arms must never erase an incompatible earlier arm.
                if let Some(exp) = expected.filter(|_| arm_ty.is_none())
                    && matches!(self.resolve_alias(exp), TypeExpr::Union(_))
                    && self.type_assignable(&t, exp)
                {
                    arm_ty = Some(exp.clone());
                    continue;
                }
                if self.resolve_alias(&t) == &TypeExpr::U64 && !Self::is_guess(&arm.body, &arm_env)
                {
                    unsigned.push(&arm.body);
                }
                arm_ty = Some(match arm_ty {
                    Some(first) => {
                        if !self.types_branch_compatible(&first, &t) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                arm.body.span(),
                                format!(
                                    "match arm returns {}, incompatible with earlier arm type {}",
                                    t.display(),
                                    first.display()
                                ),
                                vec![],
                            );
                        }
                        self.join_branch_types(first, t)
                    }
                    None => t,
                });
            }
        }
        self.moves = base.after_branches(paths.into_iter());
        self.sync_env_moved(env);
        let joined = arm_ty.unwrap_or(TypeExpr::Unit);
        if self.resolve_alias(&joined) == &TypeExpr::I64 {
            for value in unsigned {
                self.require_signed(value, f, env);
            }
        }
        joined
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_callable_invocation(
        &mut self,
        call_name: &str,
        target_fn: &FnDef,
        receiver: Option<&Operand>,
        params_slice: &[Param],
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        // The library calls the methods of a program's own `Option`, which only the program sees.
        let of_library = |f: &FnDef| {
            let origin = f.origin_module.as_deref();
            origin.is_some_and(|name| name.starts_with("<stdlib>"))
        };
        if target_fn.is_priv
            && !(of_library(f) && !of_library(target_fn))
            && !Self::same_module(&f.origin_module, &target_fn.origin_module)
            // `DUPLICATE_METHOD` says what is wrong, and the call could mean the other one.
            && !self.redefined.contains(call_name)
            && !self.diagnostics.iter().any(|d| {
                d.code == "PRIVATE_SYMBOL_ACCESS" && d.line == span.line && d.col == span.col
            })
        {
            self.error(
                "PRIVATE_SYMBOL_ACCESS",
                &f.name,
                span,
                format!(
                    "cannot call private function/method '{}' outside its defining module",
                    call_name
                ),
                vec![format!("mark `{}` as `pub`", call_name)],
            );
        }
        // Check Tier boundary!
        if active_tier == Tier::Client && target_fn.tier == Tier::Server {
            self.error(
                "TIER_BOUNDARY_VIOLATION",
                &f.name,
                span,
                format!(
                    "@client code cannot directly call @server function '{}'",
                    call_name
                ),
                vec![format!(
                    "wrap the call in an explicit RPC boundary: `@server {{ {}(...) }}`",
                    call_name
                )],
            );
        }
        // Check Effects propagation (concrete effects now; polymorphic effect parameters
        // are instantiated from callback arguments and checked after argument processing).
        self.check_contract_call(call_name, target_fn, f, span);
        let effect_params = &target_fn.effect_params;
        for effect in &target_fn.uses {
            if !effect_params.contains(effect) {
                self.require_call_effect(call_name, effect, f, span);
            }
        }
        let facts = self.facts_of_fn(call_name, target_fn);
        self.note_facts(&facts, span);
        // Check Failures propagation
        self.require_failures(call_name, target_fn, f, span);
        if args.len() != params_slice.len() {
            self.error(
                "ARG_COUNT_MISMATCH",
                &f.name,
                span,
                format!(
                    "'{}' expects {} arguments, got {}",
                    call_name,
                    params_slice.len(),
                    args.len()
                ),
                vec![],
            );
        }
        let type_params = &target_fn.type_params;
        let mut generic_subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
        let mut effect_subst: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut closures = Vec::new();
        let mut operands = Vec::new();
        // The variables that each argument changes before the function gets it.
        let mut changed = vec![Vec::new(); args.len()];
        let mut left: Vec<_> = args.iter().zip(params_slice).enumerate().collect();
        while !left.is_empty() {
            let types: Vec<_> = left.iter().map(|(_, (_, param))| &param.ty).collect();
            let next = next_param(&types, type_params, &mut generic_subst);
            let (nth, (arg, param)) = left.remove(next);
            if param.ty == TypeExpr::Named("HttpHandler".into()) {
                self.check_http_handler_arg(arg, f, env);
                continue;
            }
            if let TypeExpr::Fn {
                params: fparams,
                ret: fret,
                uses: declared,
            } = &param.ty
            {
                let fret = fret.as_ref();
                let place = format!("parameter '{}' of '{call_name}'", param.name);
                let place = (place.as_str(), declared.as_slice());
                let gets = callback_gets(fparams, &generic_subst);
                match &arg.expr {
                    Expr::Closure {
                        params,
                        body,
                        span: cspan,
                    } => {
                        if params.len() != fparams.len() {
                            self.error(
                                "ARG_COUNT_MISMATCH",
                                &f.name,
                                *cspan,
                                format!(
                                    "closure passed to '{}' expects {} parameter(s), found {}",
                                    call_name,
                                    fparams.len(),
                                    params.len()
                                ),
                                vec![],
                            );
                        }
                        let mut cenv = self.captured_env(env);
                        for (pn, pty) in params.iter().zip(gets) {
                            let vi = self.new_var(pty, false, false, false);
                            self.lent.insert(vi.binding_id);
                            self.bind(&mut cenv, pn, vi, f, *cspan);
                        }
                        let expected = subst_type_expr(fret, &generic_subst);
                        let is_known = !is_open(fret, type_params, &generic_subst);
                        let (bty, facts) = self.check_closure_body(
                            body,
                            f,
                            active_tier,
                            cenv,
                            is_known.then_some(&expected),
                            in_contract,
                        );
                        let closure = self.new_var(param.ty.clone(), false, false, false);
                        self.note_value(&closure, &arg.expr, Gets::Value, f, env);
                        closures.push(("closure".to_string(), closure.binding_id, *cspan));
                        let mut poly = (!effect_params.is_empty()).then_some(PolyEffects {
                            params: effect_params.as_slice(),
                            bound: &mut effect_subst,
                        });
                        self.check_callback(
                            ("this closure", &facts),
                            place,
                            poly.as_mut(),
                            f,
                            *cspan,
                        );
                        operands.push(Self::callback_operand(&facts, *cspan));
                        if !self.takes(fret, &bty, type_params, &mut generic_subst) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *cspan,
                                format!(
                                    "closure passed to '{}' must return {}, found {}",
                                    call_name,
                                    expected.display(),
                                    bty.display()
                                ),
                                vec![],
                            );
                        }
                    }
                    Expr::Var(vn, vspan) => {
                        if let Some(vinfo) = env.get(vn).cloned() {
                            closures.push((vn.clone(), vinfo.binding_id, *vspan));
                            if let TypeExpr::Fn {
                                params: vp,
                                ret: vr,
                                uses,
                            } = &vinfo.ty
                            {
                                let facts = self.facts_of_signature(uses);
                                let callback = format!("function '{vn}'");
                                let mut poly = (!effect_params.is_empty()).then_some(PolyEffects {
                                    params: effect_params.as_slice(),
                                    bound: &mut effect_subst,
                                });
                                self.check_callback(
                                    (&callback, &facts),
                                    place,
                                    poly.as_mut(),
                                    f,
                                    *vspan,
                                );
                                if !self.all_assignable(&gets, vp)
                                    || !self.takes(fret, vr, type_params, &mut generic_subst)
                                {
                                    self.error(
                                        "TYPE_MISMATCH",
                                        &f.name,
                                        *vspan,
                                        format!(
                                            "function value '{}' has type {}, expected {}",
                                            vn,
                                            vinfo.ty.display(),
                                            param.ty.display()
                                        ),
                                        vec![],
                                    );
                                }
                            } else if let Some((takes, _)) = closure_sig(&vinfo.ty) {
                                let closure = (vn.as_str(), vinfo.binding_id);
                                let gets: Vec<_> = gets.into_iter().map(|ty| (ty, false)).collect();
                                let wrong = if takes.len() != gets.len() {
                                    Some(format!("takes {} argument(s)", takes.len()))
                                } else {
                                    let mut poly =
                                        (!effect_params.is_empty()).then_some(PolyEffects {
                                            params: effect_params.as_slice(),
                                            bound: &mut effect_subst,
                                        });
                                    let run = self.check_closure_callback(
                                        closure,
                                        &gets,
                                        place,
                                        poly.as_mut(),
                                        f,
                                        active_tier,
                                        *vspan,
                                    );
                                    let facts = run.iter().map(|run| &run.facts);
                                    let used = facts.map(|f| Self::callback_operand(f, *vspan));
                                    operands.extend(used);
                                    run.map(|run| run.ret)
                                        .filter(|ret| {
                                            !self.takes(fret, ret, type_params, &mut generic_subst)
                                        })
                                        .map(|ret| format!("returns {}", ret.display()))
                                };
                                if let Some(wrong) = wrong {
                                    self.error(
                                        "TYPE_MISMATCH",
                                        &f.name,
                                        *vspan,
                                        format!(
                                            "the closure '{vn}' {wrong}, expected {}",
                                            param.ty.display()
                                        ),
                                        vec![],
                                    );
                                }
                            } else {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    *vspan,
                                    format!(
                                        "expected function argument of type {}, found {}",
                                        param.ty.display(),
                                        vinfo.ty.display()
                                    ),
                                    vec![],
                                );
                            }
                        } else if let Some(fn_arg) = self.fns.get(vn).copied() {
                            let mut poly = (!effect_params.is_empty()).then_some(PolyEffects {
                                params: effect_params.as_slice(),
                                bound: &mut effect_subst,
                            });
                            self.check_fn_callback(fn_arg, place, poly.as_mut(), f, *vspan);
                            let ret = &fn_arg.ret_ty;
                            let takes: Vec<_> =
                                fn_arg.params.iter().map(|p| p.ty.clone()).collect();
                            if !self.all_assignable(&gets, &takes)
                                || !self.takes(fret, ret, type_params, &mut generic_subst)
                            {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    *vspan,
                                    format!(
                                        "function '{}' has signature ({}) -> {}, expected {}",
                                        vn,
                                        fn_arg
                                            .params
                                            .iter()
                                            .map(|p| p.ty.display())
                                            .collect::<Vec<_>>()
                                            .join(", "),
                                        fn_arg.ret_ty.display(),
                                        param.ty.display()
                                    ),
                                    vec![],
                                );
                            }
                        } else {
                            self.error(
                                "UNKNOWN_VAR",
                                &f.name,
                                *vspan,
                                format!("undefined function or closure '{}'", vn),
                                vec![],
                            );
                        }
                    }
                    _ => {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            arg.span,
                            format!(
                                "parameter '{}' of '{}' expects a closure or function of type {}",
                                param.name,
                                call_name,
                                param.ty.display()
                            ),
                            vec![],
                        );
                    }
                }
                continue;
            }
            if param.mode == ParamMode::Mut && arg.mode != ParamMode::Mut {
                self.error_with_fix(
                    "MVS_MISSING_MUT",
                    &f.name,
                    arg.span,
                    format!(
                        "parameter '{}' of '{}' requires explicit `mut` at call site",
                        param.name, call_name
                    ),
                    vec![format!(
                        "pass argument as `mut {}`",
                        fmt::format_expr(&arg.expr)
                    )],
                    Some(if arg.mode == ParamMode::Read {
                        crate::parser::QuickFix::insert(arg.span, "mut ")
                    } else {
                        crate::parser::QuickFix {
                            span: arg.span,
                            replacement: "mut".into(),
                        }
                    }),
                );
            }
            if param.mode == ParamMode::Take && arg.mode != ParamMode::Take {
                self.error_with_fix(
                    "AFFINE_MISSING_TAKE",
                    &f.name,
                    arg.span,
                    format!(
                        "parameter '{}' of '{}' takes ownership; mark call argument with `take`",
                        param.name, call_name
                    ),
                    vec![format!(
                        "pass argument as `take {}`",
                        fmt::format_expr(&arg.expr)
                    )],
                    Some(if arg.mode == ParamMode::Read {
                        crate::parser::QuickFix::insert(arg.span, "take ")
                    } else {
                        crate::parser::QuickFix {
                            span: arg.span,
                            replacement: "take".into(),
                        }
                    }),
                );
            }
            if param.mode == ParamMode::Take {
                self.keep(&arg.expr);
            }
            let expected = subst_type_expr(&param.ty, &generic_subst);
            let is_known = !is_open(&param.ty, type_params, &generic_subst);
            let changes = self.changes.len();
            let aty = self.check_expr(
                &arg.expr,
                f,
                active_tier,
                env,
                is_known.then_some(&expected),
                in_contract,
            );
            let changes = self.changes[changes..].iter();
            changed[nth].extend(changes.filter(|(_, moved)| !moved).map(|(var, _)| *var));
            unify_type_params(&param.ty, &aty, type_params, &mut generic_subst);
            let resolved_param_ty = subst_type_expr(&param.ty, &generic_subst);
            if aty.is_secret() && !resolved_param_ty.is_secret() {
                self.error(
                    "INFO_FLOW_SECRET_LEAK",
                    &f.name,
                    arg.span,
                    format!(
                        "cannot pass Secret value ({}) to non-secret parameter '{}' ({})",
                        aty.display(),
                        param.name,
                        resolved_param_ty.display()
                    ),
                    vec![
                        "use `audit declassify(...)` at an audited boundary if intentional".into(),
                    ],
                );
            } else if aty.is_tainted() && !resolved_param_ty.is_tainted() {
                self.error(
                    "INFO_FLOW_TAINTED_SINK",
                    &f.name,
                    arg.span,
                    format!(
                        "cannot pass Tainted value ({}) to trusted parameter '{}' ({})",
                        aty.display(),
                        param.name,
                        resolved_param_ty.display()
                    ),
                    vec!["wrap argument with `sanitize(...)` first".into()],
                );
            } else if !self.type_assignable(&aty, &resolved_param_ty) {
                self.error(
                    "TYPE_MISMATCH",
                    &f.name,
                    arg.span,
                    format!(
                        "argument for '{}' expects {}, found {}",
                        param.name,
                        resolved_param_ty.display(),
                        aty.display()
                    ),
                    self.take_out_advice(&aty, Some(&resolved_param_ty))
                        .into_iter()
                        .collect(),
                );
            }
            if arg.mode == ParamMode::Mut {
                let root = expr_root_var(&arg.expr);
                let how = match receiver {
                    None => How::Assigns,
                    Some(_) => How::Changes,
                };
                self.check_part_change((root.as_deref(), how), &arg.expr, &aty, f, env, arg.span);
                self.note_mut_argument(target_fn, param, arg, &aty, f, env);
                if let Some(root) = root
                    && let Some(info) = env.get(&root)
                    && !info.mutable
                {
                    let (code, message, advice) = if is_list_pop(&target_fn.name) {
                        let ty = aty.display();
                        (
                            "IMMUTABLE_MUTATION",
                            format!("cannot call mutating method '{root}.pop' on immutable {ty}"),
                            format!("declare `let mut {root} = ...;`"),
                        )
                    } else {
                        (
                            "MVS_IMMUTABLE_BORROW_AS_MUT",
                            format!("cannot pass immutable variable '{root}' as `mut`"),
                            format!("declare '{root}' as `mut`"),
                        )
                    };
                    self.error(code, &f.name, arg.span, message, vec![advice]);
                }
            }
            if param.mode == ParamMode::Take || arg.mode == ParamMode::Take {
                self.take_operand(&arg.expr, &aty, Goes::To("via `take`"), f, env);
            }
            operands.push(self.operand(&arg.expr, &aty, arg.mode, env));
        }
        let mut effective_uses: Vec<String> = Vec::new();
        let mut instantiated_effects: Vec<String> = Vec::new();
        for effect in &target_fn.uses {
            if effect_params.contains(effect) {
                if let Some(inst) = effect_subst.get(effect) {
                    for e in inst {
                        if !effective_uses.contains(e) {
                            effective_uses.push(e.clone());
                        }
                        if !instantiated_effects.contains(e) {
                            instantiated_effects.push(e.clone());
                        }
                    }
                }
            } else if !effective_uses.contains(effect) {
                effective_uses.push(effect.clone());
            }
        }
        for effect in &instantiated_effects {
            self.require_call_effect(call_name, effect, f, span);
        }
        if !instantiated_effects.is_empty() {
            let poly_facts = self.facts_of_signature(&instantiated_effects);
            self.note_facts(&poly_facts, span);
        }
        self.check_operands_overlap(call_name, receiver, &operands, f);
        self.check_operands_stay_during(&effective_uses, &operands, f);
        self.check_lent_unchanged(call_name, args, &changed, f, env);
        for arg in args.iter().filter(|arg| arg.mode == ParamMode::Mut) {
            let value = fmt::format_expr(&arg.expr);
            let what = match is_list_pop(call_name) {
                true => format!("{value}.pop"),
                false => {
                    let name = crate::opt::generic_fns::source_callee(call_name);
                    format!("{name}(mut {value})")
                }
            };
            self.change_container(&arg.expr, Does::All, &what, arg.span, env);
        }
        // The function runs the closures after all arguments have their values.
        for (name, closure, span) in closures {
            self.refuse_moved_closure((&name, closure), f, span);
        }
        // Verify trait bounds on generic function calls!
        for (tp, req_trait) in &target_fn.type_bounds {
            if let Some(cty) = generic_subst.get(tp) {
                let cty_name = cty.display();
                let satisfied = self
                    .impl_traits
                    .contains(&(cty_name.clone(), req_trait.clone()))
                    || self
                        .active_type_bounds
                        .get(&cty_name)
                        .is_some_and(|bs| bs.contains(req_trait));
                if !satisfied {
                    self.error(
                        "TRAIT_BOUND_NOT_SATISFIED",
                        &f.name,
                        span,
                        format!(
                            "type '{}' does not satisfy trait bound `{}: {}` required by '{}'",
                            cty_name, tp, req_trait, call_name
                        ),
                        vec![format!(
                            "add `impl {} for {} {{ ... }}`",
                            req_trait, cty_name
                        )],
                    );
                }
            }
        }
        // The copies of the function have `u64` for what no argument decides.
        for tp in type_params {
            generic_subst.entry(tp.clone()).or_insert(TypeExpr::U64);
        }
        if self.in_contract {
            return subst_type_expr(&target_fn.ret_ty, &generic_subst);
        }
        self.check_generic_secrets(
            (call_name, target_fn),
            &effective_uses,
            &generic_subst,
            f,
            span,
        );
        self.types.generic_result(&target_fn.ret_ty, &generic_subst)
    }

    /// Refuses a secret for a type parameter of a function that can show it to others than the
    /// caller. The body knows the value only as a `T`, so nothing in it refuses this.
    fn check_generic_secrets(
        &mut self,
        (call_name, target_fn): (&str, &FnDef),
        effective_uses: &[String],
        known: &BTreeMap<String, TypeExpr>,
        f: &FnDef,
        span: Span,
    ) {
        let changes = |param: &Param| {
            let ty = subst_type_expr(&param.ty, known);
            param.mode == ParamMode::Mut && !self.types.has_secret(&ty)
        };
        if effective_uses.is_empty() && !target_fn.params.iter().any(changes) {
            return;
        }
        let mut params = target_fn.type_params.iter();
        let secret = params.find_map(|param| {
            let ty = known.get(param)?;
            self.types.has_secret(ty).then(|| (param, ty.display()))
        });
        if let Some((param, ty)) = secret {
            let message = format!(
                "a Secret value ({ty}) cannot be the `{param}` of '{call_name}', which has effects \
                 or changes another value"
            );
            let advice = vec![super::methods::DECLASSIFY.into()];
            self.error("INFO_FLOW_SECRET_LEAK", &f.name, span, message, advice);
        }
    }

    fn all_assignable(&self, found: &[TypeExpr], params: &[TypeExpr]) -> bool {
        let mut pairs = found.iter().zip(params);
        found.len() == params.len() && pairs.all(|(ty, param)| self.type_assignable(ty, param))
    }

    /// Whether a parameter of type `param` takes a value of type `found`, which can decide what
    /// the `type_params` in it are.
    fn takes(
        &self,
        param: &TypeExpr,
        found: &TypeExpr,
        type_params: &[String],
        known: &mut BTreeMap<String, TypeExpr>,
    ) -> bool {
        unify_type_params(param, found, type_params, known);
        self.type_assignable(found, &subst_type_expr(param, known))
    }
}
