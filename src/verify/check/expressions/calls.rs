use super::super::*;
use crate::verify::expr_ty::{callback_gets, is_open, next_param};

impl Checker<'_> {
    fn bind_tuple_pattern(
        &mut self,
        pats: &[Pattern],
        sty: &TypeExpr,
        arm_env: &mut BTreeMap<String, VarInfo>,
        f: &FnDef,
        span: Span,
    ) {
        let resolved = self.resolve_alias(sty).clone();
        let sdef = match &resolved {
            TypeExpr::Named(n) => self.structs.get(n).cloned(),
            _ => None,
        };
        let Some(sd) = sdef else {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                span,
                format!(
                    "tuple pattern cannot match non-tuple type {}",
                    sty.display()
                ),
                vec![],
            );
            return;
        };
        if sd.fields.len() != pats.len() {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                span,
                format!(
                    "tuple pattern arity mismatch: expected {} element(s), found {}",
                    sd.fields.len(),
                    pats.len()
                ),
                vec![],
            );
            return;
        }
        for (i, sub) in pats.iter().enumerate() {
            let fty = sd
                .fields
                .iter()
                .find(|fd| fd.name == format!("_{i}"))
                .map(|fd| fd.ty.clone())
                .unwrap_or(TypeExpr::U64);
            match sub {
                Pattern::Wildcard | Pattern::Int(_) | Pattern::Bool(_) => {}
                Pattern::Range {
                    start,
                    end,
                    inclusive,
                } => {
                    let resolved = self.resolve_alias(&fty);
                    if !matches!(resolved, TypeExpr::U64 | TypeExpr::I64) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            span,
                            format!(
                                "range pattern cannot match tuple element of type {}",
                                fty.display()
                            ),
                            vec![],
                        );
                    } else if (*inclusive && start > end) || (!*inclusive && start >= end) {
                        self.error(
                            "EMPTY_RANGE_PATTERN",
                            &f.name,
                            span,
                            format!(
                                "empty range pattern {}..{}{}",
                                start,
                                if *inclusive { "=" } else { "" },
                                end
                            ),
                            vec![],
                        );
                    }
                }
                Pattern::Or(alts) => {
                    for alt in alts {
                        self.check_sub_pattern(alt, &fty, arm_env, f, span);
                    }
                }
                Pattern::Str(_) => {
                    if !matches!(self.resolve_alias(&fty), TypeExpr::Str) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            span,
                            format!(
                                "string pattern cannot match tuple element of type {}",
                                fty.display()
                            ),
                            vec![],
                        );
                    }
                }
                Pattern::Bind(bname) => {
                    let owned = !self.is_owned_heap_handle_ty(&fty);
                    let vi = self.new_var(fty, false, false, owned);
                    self.bind(arm_env, bname, vi, f, span);
                }
                Pattern::Tuple(nested) => {
                    self.bind_tuple_pattern(nested, &fty, arm_env, f, span);
                }
                Pattern::Variant {
                    typestate,
                    variant,
                    bind: Some(bname),
                } => {
                    let vi = self.new_var(
                        TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        false,
                        false,
                        true,
                    );
                    self.bind(arm_env, bname, vi, f, span);
                }
                Pattern::Variant { bind: None, .. } => {}
            }
        }
    }

    fn check_sub_pattern(
        &mut self,
        pat: &Pattern,
        fty: &TypeExpr,
        arm_env: &mut BTreeMap<String, VarInfo>,
        f: &FnDef,
        span: Span,
    ) {
        match pat {
            Pattern::Wildcard | Pattern::Int(_) | Pattern::Bool(_) => {}
            Pattern::Range {
                start,
                end,
                inclusive,
            } => {
                let resolved = self.resolve_alias(fty);
                if !matches!(resolved, TypeExpr::U64 | TypeExpr::I64) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        span,
                        format!("range pattern cannot match value of type {}", fty.display()),
                        vec![],
                    );
                } else if (*inclusive && start > end) || (!*inclusive && start >= end) {
                    self.error(
                        "EMPTY_RANGE_PATTERN",
                        &f.name,
                        span,
                        format!(
                            "empty range pattern {}..{}{}",
                            start,
                            if *inclusive { "=" } else { "" },
                            end
                        ),
                        vec![],
                    );
                }
            }
            Pattern::Str(_) => {
                if !matches!(self.resolve_alias(fty), TypeExpr::Str) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        span,
                        format!(
                            "string pattern cannot match value of type {}",
                            fty.display()
                        ),
                        vec![],
                    );
                }
            }
            Pattern::Bind(bname) => {
                let owned = !self.is_owned_heap_handle_ty(fty);
                let vi = self.new_var(fty.clone(), false, false, owned);
                self.bind(arm_env, bname, vi, f, span);
            }
            Pattern::Tuple(nested) => {
                self.bind_tuple_pattern(nested, fty, arm_env, f, span);
            }
            Pattern::Or(alts) => {
                for alt in alts {
                    self.check_sub_pattern(alt, fty, arm_env, f, span);
                }
            }
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(bname),
            } => {
                let vi = self.new_var(
                    TypeExpr::Typestate(typestate.clone(), variant.clone()),
                    false,
                    false,
                    true,
                );
                self.bind(arm_env, bname, vi, f, span);
            }
            Pattern::Variant { bind: None, .. } => {}
        }
    }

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
        let base = self.moves.clone();
        let mut paths = Vec::new();
        let mut arm_ty: Option<TypeExpr> = None;
        self.check_match_coverage(scrutinee, &sty, arms, f, span, env);
        let scrut_is_owned = self.is_owned_heap_handle_ty(&sty);
        for arm in arms {
            let mut arm_env = base_env.clone();
            self.moves = base.clone();
            let first_bound = self.next_binding_id;
            match &arm.pattern {
                Pattern::Bind(bname) => {
                    // Binding an owned scrutinee in `match` borrows it; it does not transfer ownership.
                    let mut vi = self.new_var(sty.clone(), false, false, !scrut_is_owned);
                    vi.guessed = Self::is_guess(scrutinee, &base_env);
                    self.note_value(&vi, scrutinee, f, &base_env);
                    self.bind(&mut arm_env, bname, vi, f, span);
                }
                Pattern::Variant {
                    typestate,
                    variant,
                    bind: Some(bname),
                } => {
                    let vi = self.new_var(
                        TypeExpr::Typestate(typestate.clone(), variant.clone()),
                        false,
                        false,
                        true,
                    );
                    self.note_value(&vi, scrutinee, f, &base_env);
                    self.bind(&mut arm_env, bname, vi, f, span);
                }
                Pattern::Str(_) => {
                    let resolved = self.resolve_alias(&sty);
                    if !matches!(resolved, TypeExpr::Str) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            arm.span,
                            format!(
                                "string pattern cannot match scrutinee of type {}",
                                sty.display()
                            ),
                            vec![],
                        );
                    }
                }
                Pattern::Range {
                    start,
                    end,
                    inclusive,
                } => {
                    let resolved = self.resolve_alias(&sty);
                    if !matches!(resolved, TypeExpr::U64 | TypeExpr::I64) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            arm.span,
                            format!(
                                "range pattern cannot match scrutinee of type {}",
                                sty.display()
                            ),
                            vec![],
                        );
                    } else if (*inclusive && start > end) || (!*inclusive && start >= end) {
                        self.error(
                            "EMPTY_RANGE_PATTERN",
                            &f.name,
                            arm.span,
                            format!(
                                "empty range pattern {}..{}{}",
                                start,
                                if *inclusive { "=" } else { "" },
                                end
                            ),
                            vec![],
                        );
                    }
                }
                Pattern::Or(alts) => {
                    for alt in alts {
                        self.check_sub_pattern(alt, &sty, &mut arm_env, f, arm.span);
                    }
                }
                Pattern::Tuple(pats) => {
                    self.bind_tuple_pattern(pats, &sty, &mut arm_env, f, arm.span);
                }
                _ => {}
            }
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
                        vec![],
                    );
                }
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
                let peeled_body = Self::peel_transparent_expr(&arm.body);
                if let Expr::Var(vn, vspan) = peeled_body {
                    if let Some(vinfo) = arm_env.get(vn).cloned() {
                        if !self.is_owned(&vinfo) {
                            self.error(
                                "MVS_BORROW_ESCAPE_RETURN",
                                &f.name,
                                *vspan,
                                format!(
                                    "cannot return borrowed handle '{}' ({}) from match arm; ownership must be transferred via `take`",
                                    vn,
                                    vinfo.ty.display()
                                ),
                                vec![],
                            );
                        }
                    }
                    self.mark_var_moved(&mut arm_env, vn, vspan.line);
                } else if matches!(peeled_body, Expr::FieldAccess { .. }) {
                    // Allow destructuring partial move out of an owned enum variant binding
                    // (e.g. `match opt_vec { Option<Vec>.Some(s) => s.value, ... }`), transferring
                    // ownership cleanly while marking a local scrutinee variable as moved!
                    if Self::moves_out_of_variant(arm) {
                        match Self::peel_transparent_expr(scrutinee) {
                            Expr::Var(sv, sspan) => {
                                if let Some(sinfo) = base_env.get(sv).cloned() {
                                    if !self.is_owned(&sinfo) {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            &f.name,
                                            *sspan,
                                            format!(
                                                "cannot move owned payload out of borrowed enum '{}' ({}); transfer ownership with `take`",
                                                sv,
                                                sinfo.ty.display()
                                            ),
                                            vec![format!(
                                                "change parameter '{}' to `take {}: {}`",
                                                sv,
                                                sv,
                                                sinfo.ty.display()
                                            )],
                                        );
                                    }
                                }
                                self.mark_var_moved(&mut arm_env, sv, arm.body.span().line);
                            }
                            Expr::FieldAccess { .. } => {
                                self.error(
                                    "DROP_ALIAS",
                                    &f.name,
                                    arm.body.span(),
                                    "cannot move an owned enum payload out of an enclosing struct field".into(),
                                    vec![],
                                );
                            }
                            _ if self.expr_may_borrow_handle(scrutinee, &base_env) => {
                                self.error(
                                    "MVS_MOVE_FROM_BORROW",
                                    &f.name,
                                    arm.body.span(),
                                    "cannot move an owned payload out of a borrowed container element".into(),
                                    vec![],
                                );
                            }
                            _ => {}
                        }
                    } else {
                        self.error(
                            "DROP_ALIAS",
                            &f.name,
                            arm.body.span(),
                            "cannot move an owned field out of its enclosing struct".into(),
                            vec![],
                        );
                    }
                }
            }
            self.note_tail(&arm.body, &arm_env);
            if !expr_always_leaves(&arm.body) {
                paths.push(std::mem::take(&mut self.moves));
            }
            if !discarded && !arm_diverges {
                if let Some(exp) = expected {
                    if matches!(self.resolve_alias(exp), TypeExpr::Union(_))
                        && self.type_assignable(&t, exp)
                    {
                        arm_ty = Some(exp.clone());
                        continue;
                    }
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
        self.moves = Moves::after_paths(paths.into_iter()).unwrap_or(base);
        self.sync_env_moved(env);
        arm_ty.unwrap_or(TypeExpr::Unit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_callable_invocation(
        &mut self,
        call_name: &str,
        target_fn: &FnDef,
        params_slice: &[Param],
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        if target_fn.is_priv
            && !Self::same_module(&f.origin_module, &target_fn.origin_module)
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
        // MVS Aliasing check across call arguments!
        let mut mut_roots: BTreeSet<String> = BTreeSet::new();
        let mut all_roots: BTreeSet<String> = BTreeSet::new();
        for arg in args {
            if let Some(root) = expr_root_var(&arg.expr) {
                if arg.mode == ParamMode::Mut {
                    if mut_roots.contains(&root) || all_roots.contains(&root) {
                        self.error(
                            "MVS_ALIASING_VIOLATION",
                            &f.name,
                            arg.span,
                            format!(
                                "mutable aliasing violation: '{}' cannot be passed as `mut` alongside another active borrow in the same call to '{}'",
                                root, call_name
                            ),
                            vec!["Mutable Value Semantics enforces exclusive access: pass distinct variables or copy/split first".into()],
                        );
                    }
                    mut_roots.insert(root.clone());
                } else if mut_roots.contains(&root) {
                    self.error(
                        "MVS_ALIASING_VIOLATION",
                        &f.name,
                        arg.span,
                        format!(
                            "mutable aliasing violation: '{}' is borrowed both mutably and immutably in call to '{}'",
                            root, call_name
                        ),
                        vec![],
                    );
                }
                all_roots.insert(root);
            }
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
        // Check Effects propagation
        self.check_contract_call(call_name, target_fn, f, span);
        for effect in &target_fn.uses {
            self.require_call_effect(call_name, effect, f, span);
        }
        // Check Failures propagation
        for err in &target_fn.fails {
            if !f.fails.contains(err) {
                self.error(
                    "UNDECLARED_FAILURE",
                    &f.name,
                    span,
                    format!(
                        "calling '{}' may fail with '{}', not declared in '{}'`s `fails {{ ... }}`",
                        call_name, err, f.name
                    ),
                    vec![format!(
                        "add `{}` to `fails {{ ... }}` on function '{}'",
                        err, f.name
                    )],
                );
            }
        }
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
        let mut closures = Vec::new();
        let mut left: Vec<_> = args.iter().zip(params_slice).collect();
        while !left.is_empty() {
            let types: Vec<_> = left.iter().map(|(_, param)| &param.ty).collect();
            let (arg, param) = left.remove(next_param(&types, type_params, &mut generic_subst));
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
                        let closure = self.new_var(param.ty.clone(), false, false, false);
                        self.note_value(&closure, &arg.expr, f, env);
                        closures.push((closure.binding_id, *cspan));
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
                        self.check_callback(("this closure", &facts), place, f, *cspan);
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
                            closures.push((vinfo.binding_id, *vspan));
                            if let TypeExpr::Fn {
                                params: vp,
                                ret: vr,
                                uses,
                            } = &vinfo.ty
                            {
                                let facts = ClosureFacts {
                                    uses: uses.iter().cloned().collect(),
                                    ..ClosureFacts::default()
                                };
                                let callback = format!("function '{vn}'");
                                self.check_callback((&callback, &facts), place, f, *vspan);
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
                                    let ret = self.check_closure_callback(
                                        closure,
                                        &gets,
                                        place,
                                        f,
                                        active_tier,
                                        *vspan,
                                    );
                                    ret.filter(|ret| {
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
                            self.check_fn_callback(fn_arg, place, f, *vspan);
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
                self.error(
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
                );
            }
            if param.mode == ParamMode::Take && arg.mode != ParamMode::Take {
                self.error(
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
                );
            }
            if param.mode == ParamMode::Take {
                self.keep(&arg.expr);
            }
            let expected = subst_type_expr(&param.ty, &generic_subst);
            let is_known = !is_open(&param.ty, type_params, &generic_subst);
            let aty = self.check_expr(
                &arg.expr,
                f,
                active_tier,
                env,
                is_known.then_some(&expected),
                in_contract,
            );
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
                    vec![],
                );
            }
            if arg.mode == ParamMode::Mut {
                let root = expr_root_var(&arg.expr);
                self.check_part_change(root.as_deref(), &arg.expr, &aty, f, env, arg.span);
                if let Some(root) = root {
                    if let Some(info) = env.get(&root) {
                        if !info.mutable {
                            self.error(
                                "MVS_IMMUTABLE_BORROW_AS_MUT",
                                &f.name,
                                arg.span,
                                format!("cannot pass immutable variable '{}' as `mut`", root),
                                vec![format!("declare '{}' as `mut`", root)],
                            );
                        }
                    }
                }
            }
            if param.mode == ParamMode::Take || arg.mode == ParamMode::Take {
                self.take_value(&arg.expr, &aty, f, env, arg.span);
            }
        }
        // The function runs the closures after all arguments have their values.
        for (closure, span) in closures {
            self.refuse_moved_closure(closure, f, span);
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
        subst_type_expr(&target_fn.ret_ty, &generic_subst)
    }

    /// Moves the value of `e`, which has the type `ty`, into a `take` parameter or a method that
    /// takes `self`. Refuses it if another value still owns this one.
    pub(super) fn take_value(
        &mut self,
        e: &Expr,
        ty: &TypeExpr,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        match Self::peel_transparent_expr(e) {
            Expr::Var(name, var_span) => {
                let borrowed = env
                    .get(name)
                    .filter(|info| !self.is_owned(info) && self.is_owned_heap_handle_ty(&info.ty))
                    .map(|info| info.ty.display());
                if let Some(ty) = borrowed {
                    self.error(
                        "MVS_MOVE_FROM_BORROW",
                        &f.name,
                        *var_span,
                        format!("cannot move borrowed handle '{name}' ({ty}) via `take`"),
                        vec![format!(
                            "change parameter '{name}' on '{}' to `take {name}: {ty}`",
                            f.name
                        )],
                    );
                }
                self.mark_var_moved(env, name, var_span.line);
            }
            _ if !self.is_owned_heap_handle_ty(ty) => {}
            Expr::FieldAccess { .. } => self.error(
                "DROP_ALIAS",
                &f.name,
                span,
                "cannot move an owned field out of its enclosing struct via `take`".into(),
                vec![],
            ),
            _ if self.expr_may_borrow_handle(e, env) => self.error(
                "MVS_MOVE_FROM_BORROW",
                &f.name,
                span,
                format!(
                    "cannot move borrowed container element ({}) via `take`",
                    ty.display()
                ),
                vec![],
            ),
            _ => {}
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
