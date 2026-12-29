use super::*;

impl Checker {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_match_expr(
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
        let base_moved = self.moved_bindings.clone();
        let mut merged_moved = base_moved.clone();
        let mut arm_ty: Option<TypeExpr> = None;
        let mut covered_variants: BTreeSet<String> = BTreeSet::new();
        let mut has_wildcard = false;
        let scrut_is_owned = self.is_owned_heap_handle_ty(&sty);
        for arm in arms {
            let mut arm_env = base_env.clone();
            self.moved_bindings = base_moved.clone();
            match &arm.pattern {
                Pattern::Wildcard => {
                    if arm.guard.is_none() {
                        has_wildcard = true;
                    }
                }
                Pattern::Bind(bname) => {
                    if arm.guard.is_none() {
                        has_wildcard = true;
                    }
                    // Binding an owned scrutinee in `match` borrows it; it does not transfer ownership.
                    let vi = self.new_var(sty.clone(), false, false, !scrut_is_owned);
                    arm_env.insert(bname.clone(), vi);
                }
                Pattern::Variant {
                    typestate,
                    variant,
                    bind,
                } => {
                    if arm.guard.is_none() {
                        covered_variants.insert(variant.clone());
                    }
                    if let Some(bname) = bind {
                        let vi = self.new_var(
                            TypeExpr::Typestate(typestate.clone(), variant.clone()),
                            false,
                            false,
                            true,
                        );
                        arm_env.insert(bname.clone(), vi);
                    }
                }
                _ => {}
            }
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
                        if !vinfo.owned {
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
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        arm.body.span(),
                        "cannot move an owned field out of its enclosing struct".into(),
                        vec![],
                    );
                }
            }
            for (bid, line) in &self.moved_bindings {
                merged_moved.entry(*bid).or_insert(*line);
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
        self.moved_bindings = merged_moved;
        self.sync_env_moved(env);
        // Exhaustiveness check for `enum` sum types!
        if !has_wildcard {
            let enum_name = match &sty {
                TypeExpr::Named(n) => Some(n.as_str()),
                TypeExpr::Typestate(n, _) => Some(n.as_str()),
                _ => None,
            };
            if let Some(ename) = enum_name {
                if let Some(ts_def) = self.typestates.get(ename) {
                    if !ts_def.is_linear {
                        let missing: Vec<String> = ts_def
                            .variants
                            .iter()
                            .filter(|v| !covered_variants.contains(&v.name))
                            .map(|v| format!("{}.{}", ename, v.name))
                            .collect();
                        if !missing.is_empty() {
                            self.error(
                                "MATCH_NON_EXHAUSTIVE",
                                &f.name,
                                span,
                                format!(
                                    "non-exhaustive match on enum '{}': missing variants [{}]",
                                    ename,
                                    missing.join(", ")
                                ),
                                vec!["add arms for all missing variants or a `_ => ...` wildcard"
                                    .into()],
                            );
                        }
                    }
                }
            }
        }
        arm_ty.unwrap_or(TypeExpr::Unit)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_callable_invocation(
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
        for eff in &target_fn.uses {
            if !f.uses.contains(eff) && !self.handled_effects.contains(eff) {
                self.error(
                    "UNDECLARED_EFFECT",
                    &f.name,
                    span,
                    format!(
                        "calling '{}' requires effect '{}', which is not declared in '{}'`s `uses {{ ... }}`",
                        call_name, eff, f.name
                    ),
                    vec![format!(
                        "add `{}` to `uses {{ ... }}` on function '{}'",
                        eff, f.name
                    )],
                );
            }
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
        let mut generic_subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
        for (arg, param) in args.iter().zip(params_slice.iter()) {
            if param.ty == TypeExpr::Named("HttpHandler".into()) {
                self.check_http_handler_arg(arg, f, env);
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
            let expected_param_ty = subst_type_expr(&param.ty, &generic_subst);
            let is_unbound_tp = matches!(&expected_param_ty, TypeExpr::Named(tp) if target_fn.type_params.contains(tp));
            let aty = self.check_expr(
                &arg.expr,
                f,
                active_tier,
                env,
                if is_unbound_tp {
                    None
                } else {
                    Some(&expected_param_ty)
                },
                in_contract,
            );
            let resolved_param_ty = if let TypeExpr::Named(tp) = &expected_param_ty {
                if target_fn.type_params.contains(tp) {
                    generic_subst.insert(tp.clone(), aty.clone());
                    aty.clone()
                } else {
                    expected_param_ty
                }
            } else {
                expected_param_ty
            };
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
                if let Some(root) = expr_root_var(&arg.expr) {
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
                let peeled_arg = Self::peel_transparent_expr(&arg.expr);
                if matches!(peeled_arg, Expr::FieldAccess { .. })
                    && (self.type_needs_drop(&resolved_param_ty)
                        || self.is_owned_heap_handle_ty(&resolved_param_ty))
                {
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        arg.span,
                        "cannot move an owned field out of its enclosing struct via `take`".into(),
                        vec![],
                    );
                }
                if !matches!(peeled_arg, Expr::Var(_, _) | Expr::FieldAccess { .. })
                    && self.is_owned_heap_handle_ty(&aty)
                    && self.expr_may_borrow_handle(&arg.expr, env)
                {
                    self.error(
                        "MVS_MOVE_FROM_BORROW",
                        &f.name,
                        arg.span,
                        format!(
                            "cannot move borrowed container element ({}) via `take`",
                            aty.display()
                        ),
                        vec![],
                    );
                }
                if let Expr::Var(vname, vspan) = peeled_arg {
                    let borrow_err = env.get(vname).and_then(|info| {
                        if !info.owned && self.is_owned_heap_handle_ty(&info.ty) {
                            Some(info.ty.display())
                        } else {
                            None
                        }
                    });
                    if let Some(ty_disp) = borrow_err {
                        self.error(
                            "MVS_MOVE_FROM_BORROW",
                            &f.name,
                            *vspan,
                            format!(
                                "cannot move borrowed handle '{}' ({}) via `take`",
                                vname, ty_disp
                            ),
                            vec![format!(
                                "change parameter '{}' on '{}' to `take {}: {}`",
                                vname, f.name, vname, ty_disp
                            )],
                        );
                    }
                    self.mark_var_moved(env, vname, vspan.line);
                }
            }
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
        subst_type_expr(&target_fn.ret_ty, &generic_subst)
    }

    pub(super) fn check_expr(
        &mut self,
        expr: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        match expr {
            Expr::IntLit(v, _) => {
                if let Some(TypeExpr::U64) = expected {
                    if *v >= 0 {
                        return TypeExpr::U64;
                    }
                }
                if let Some(TypeExpr::I64) = expected {
                    return TypeExpr::I64;
                }
                // Default to u64 if >= 0 and fits u64 when expected is not i64
                if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::FloatLit(_, _) => TypeExpr::F64,
            Expr::BoolLit(_, _) => TypeExpr::Bool,
            Expr::StrLit(_, _) => TypeExpr::Str,
            Expr::UnitLit(_) => TypeExpr::Unit,
            Expr::Old(inner, span) => {
                if !in_contract {
                    self.error(
                        "OLD_OUTSIDE_CONTRACT",
                        &f.name,
                        *span,
                        "`old(...)` can only be used inside `ensures` contract clauses".into(),
                        vec![],
                    );
                }
                self.check_expr(inner, f, active_tier, env, expected, in_contract)
            }
            Expr::Hole { name, span } => {
                self.hole_counter += 1;
                let id = name
                    .clone()
                    .unwrap_or_else(|| format!("hole_{}", self.hole_counter));
                let exp_ty = expected.cloned().unwrap_or(TypeExpr::Unit);
                let in_scope = env
                    .iter()
                    .filter(|(_, v)| !v.moved)
                    .map(|(k, v)| {
                        let m = if v.linear {
                            "take"
                        } else if v.mutable {
                            "mut"
                        } else {
                            "read"
                        };
                        (k.clone(), m.to_string(), v.ty.display())
                    })
                    .collect();
                let ensures_clauses = f.ensures.iter().map(fmt::format_expr).collect();
                self.holes.push(TypedHoleInfo {
                    id,
                    fn_name: f.name.clone(),
                    line: span.line,
                    col: span.col,
                    expected_type: exp_ty.display(),
                    available_effects: f.uses.clone(),
                    in_scope,
                    ensures_clauses,
                });
                exp_ty
            }
            Expr::Var(name, span) => {
                if let Some(info) = env.get(name).cloned() {
                    if info.moved && !in_contract {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved linear value '{}' (previously consumed at line {})",
                                name,
                                info.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "linear typestate '{}' can only be consumed once (prevents double-spend / illegal state reuse)",
                                name
                            )],
                        );
                    }
                    info.ty
                } else {
                    self.error(
                        "UNKNOWN_VAR",
                        &f.name,
                        *span,
                        format!("undefined variable '{}'", name),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
            Expr::Unary {
                op,
                expr: inner,
                span,
            } => {
                let ity = self.check_expr(inner, f, active_tier, env, expected, in_contract);
                match op {
                    UnaryOp::Not => {
                        if ity != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("operator '!' expects bool, found {}", ity.display()),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    UnaryOp::Neg => {
                        let ity = self.resolve_alias(&ity).clone();
                        if !ity.is_numeric() {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("unary '-' expects numeric type, found {}", ity.display()),
                                vec![],
                            );
                        }
                        if ity == TypeExpr::F64 {
                            TypeExpr::F64
                        } else {
                            TypeExpr::I64
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let raw_lty = self.check_expr(lhs, f, active_tier, env, None, in_contract);
                let lty = self.resolve_alias(&raw_lty).clone();
                let raw_rty = self.check_expr(rhs, f, active_tier, env, Some(&lty), in_contract);
                let rty = self.resolve_alias(&raw_rty).clone();
                let lhs_tp =
                    matches!(&lty, TypeExpr::Named(n) if self.active_type_params.contains(n));
                let rhs_tp =
                    matches!(&rty, TypeExpr::Named(n) if self.active_type_params.contains(n));
                match op {
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::WrapAdd
                    | BinOp::WrapSub
                    | BinOp::WrapMul
                    | BinOp::Div
                    | BinOp::Mod => {
                        if (!lty.is_numeric() && !lhs_tp) || (!rty.is_numeric() && !rhs_tp) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "arithmetic '{}' requires numeric operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        if lhs_tp {
                            lty
                        } else if lty == TypeExpr::F64 || rty == TypeExpr::F64 {
                            TypeExpr::F64
                        } else if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        if !matches!(lty, TypeExpr::U64 | TypeExpr::I64)
                            || !matches!(rty, TypeExpr::U64 | TypeExpr::I64)
                        {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "bitwise '{}' requires integer operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        if (!lty.is_numeric() && !lhs_tp) || (!rty.is_numeric() && !rhs_tp) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "comparison '{}' requires numeric operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    BinOp::Eq | BinOp::Ne => TypeExpr::Bool,
                    BinOp::And | BinOp::Or => {
                        if lty != TypeExpr::Bool || rty != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "logical '{}' requires bool operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                }
            }
            Expr::FieldAccess {
                expr: inner,
                field,
                span,
            } => {
                let bty = self.check_expr(inner, f, active_tier, env, None, in_contract);
                self.lookup_field_type(&bty, field, &f.name, &f.origin_module, *span)
            }
            Expr::TableIndex { table, key, span } => {
                if self.tables.contains_key(table) {
                    if !in_contract {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *span);
                    }
                    let _kty = self.check_expr(
                        key,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Key(table.clone())),
                        in_contract,
                    );
                    TypeExpr::Named(table.clone())
                } else if let Some(vinfo) = env.get(table).cloned() {
                    if vinfo.moved && !in_contract {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved handle '{}' in index expression (moved at line {})",
                                table,
                                vinfo.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "'{}' was moved via `take {}` and can no longer be indexed",
                                table, table
                            )],
                        );
                    }
                    let _kty = self.check_expr(key, f, active_tier, env, None, in_contract);
                    match vinfo.ty {
                        TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                        TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                        TypeExpr::Named(ref n) if n == "Vec" => TypeExpr::U64,
                        TypeExpr::Named(ref n) if parse_map_kv_tys(n).is_some() => {
                            parse_map_kv_tys(n).unwrap().1
                        }
                        TypeExpr::Named(ref n) if n.starts_with("Vec<") && n.ends_with('>') => {
                            TypeExpr::Named(n[4..n.len() - 1].to_string())
                        }
                        other => {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("cannot index value of type {}", other.display()),
                                vec![],
                            );
                            TypeExpr::U64
                        }
                    }
                } else {
                    if !in_contract {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *span);
                    }
                    let _kty = self.check_expr(
                        key,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Key(table.clone())),
                        in_contract,
                    );
                    TypeExpr::Named(table.clone())
                }
            }
            Expr::StructLit { name, fields, span } => {
                if let Some(sdef) = self.structs.get(name).cloned() {
                    if !Self::same_module(&f.origin_module, &sdef.origin_module) {
                        if let Some(pfd) = sdef.fields.iter().find(|fd| fd.is_priv) {
                            self.error(
                                "PRIVATE_FIELD_ACCESS",
                                &f.name,
                                *span,
                                format!(
                                    "cannot construct struct '{}' with private field '{}' outside its defining module",
                                    name, pfd.name
                                ),
                                vec![format!(
                                    "use a public constructor method on '{}'",
                                    name
                                )],
                            );
                        }
                    }
                    let mut seen_fields: BTreeSet<String> = BTreeSet::new();
                    for (fname, fexpr) in fields {
                        if !seen_fields.insert(fname.clone()) {
                            self.error(
                                "DUPLICATE_FIELD",
                                &f.name,
                                fexpr.span(),
                                format!("duplicate field '{}' in struct literal '{}'", fname, name),
                                vec![],
                            );
                        }
                        if let Some(fd) = sdef.fields.iter().find(|x| &x.name == fname) {
                            let vty = self.check_expr(
                                fexpr,
                                f,
                                active_tier,
                                env,
                                Some(&fd.ty),
                                in_contract,
                            );
                            if !self.type_assignable(&vty, &fd.ty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    fexpr.span(),
                                    format!(
                                        "field '{}.{}' expects {}, found {}",
                                        name,
                                        fname,
                                        fd.ty.display(),
                                        vty.display()
                                    ),
                                    vec![],
                                );
                            }
                            if !in_contract && self.is_owned_heap_handle_ty(&fd.ty) {
                                match Self::peel_transparent_expr(fexpr) {
                                    Expr::Var(vn, vspan) => {
                                        if let Some(info) = env.get(vn).cloned() {
                                            if !info.owned {
                                                self.error(
                                                    "MVS_MOVE_FROM_BORROW",
                                                    &f.name,
                                                    *vspan,
                                                    format!(
                                                        "cannot move borrowed value '{}' ({}) into struct field '{}.{}'",
                                                        vn,
                                                        info.ty.display(),
                                                        name,
                                                        fname
                                                    ),
                                                    vec![format!(
                                                        "change parameter '{}' to `take {}: {}`",
                                                        vn,
                                                        vn,
                                                        info.ty.display()
                                                    )],
                                                );
                                            }
                                        }
                                        self.mark_var_moved(env, vn, vspan.line);
                                    }
                                    Expr::FieldAccess { .. } => {
                                        self.error(
                                            "DROP_ALIAS",
                                            &f.name,
                                            fexpr.span(),
                                            format!(
                                                "cannot move owned field out of struct into '{}.{}'",
                                                name, fname
                                            ),
                                            vec![],
                                        );
                                    }
                                    _ if self.expr_may_borrow_handle(fexpr, env) => {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            &f.name,
                                            fexpr.span(),
                                            format!(
                                                "cannot move borrowed container element ({}) into struct field '{}.{}'",
                                                fd.ty.display(),
                                                name,
                                                fname
                                            ),
                                            vec![],
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        } else {
                            self.error(
                                "UNKNOWN_FIELD",
                                &f.name,
                                *span,
                                format!("struct '{}' has no field '{}'", name, fname),
                                vec![],
                            );
                        }
                    }
                    for fd in &sdef.fields {
                        if !seen_fields.contains(&fd.name) {
                            self.error(
                                "MISSING_FIELD",
                                &f.name,
                                *span,
                                format!("missing field '{}' in struct literal '{}'", fd.name, name),
                                vec![format!("provide `{}: ...`", fd.name)],
                            );
                        }
                    }
                    TypeExpr::Named(name.clone())
                } else {
                    self.error(
                        "UNKNOWN_STRUCT",
                        &f.name,
                        *span,
                        format!("undefined struct '{}'", name),
                        vec![],
                    );
                    TypeExpr::Named(name.clone())
                }
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                span,
            } => {
                if let Some(ts) = self.typestates.get(typestate).cloned() {
                    if let Some(vdef) = ts.variants.iter().find(|v| &v.name == variant) {
                        for (fname, fexpr) in fields {
                            if let Some(fd) = vdef.fields.iter().find(|x| &x.name == fname) {
                                let vty = self.check_expr(
                                    fexpr,
                                    f,
                                    active_tier,
                                    env,
                                    Some(&fd.ty),
                                    in_contract,
                                );
                                if !self.type_assignable(&vty, &fd.ty) {
                                    self.error(
                                        "TYPE_MISMATCH",
                                        &f.name,
                                        fexpr.span(),
                                        format!(
                                            "variant '{}.{}' field '{}' expects {}, found {}",
                                            typestate,
                                            variant,
                                            fname,
                                            fd.ty.display(),
                                            vty.display()
                                        ),
                                        vec![],
                                    );
                                }
                            }
                        }
                        // Also mark any typestate param of the same typestate as transitioned/consumed if fields were read from it?
                        // No, explicit `take` / move handles consumption cleanly; however if constructing a new variant in a fn taking `take p: Payment<Pending>`,
                        // let's check explicit consumption via `consume(...)` OR direct return / transition!
                        // Wait: if someone writes `Payment.Settled { receipt: id }` inside `fn settle(take p: Payment<Pending>)`,
                        // p's fields were read and we transitioned `Payment` to a new state. Let's mark a `take` typestate param as consumed ONLY if it's explicitly moved via `take p` or returned, OR transitioned when constructing a new variant of the same typestate!
                        // Wait: if we mark it consumed when constructing `Payment.Settled` AND then someone ALSO writes `take p` again later, it catches double-spend!
                        // Even cleaner: let's ONLY consume a `take` linear variable when passed as `take var` OR returned OR `consume(take var)`. And if a function takes `take p: Payment<Pending>` and reads `p.amount` without ever passing `take p` elsewhere, wait — in `settle(take p: Payment<Pending>)` the function itself consumes `p` by returning `Payment<Settled>`!
                        // So let's mark `p` as consumed if the user passes `take p` to a callee OR transitions to another variant of the SAME typestate (only once; a second transition of the same typestate checks if another unconsumed token exists or flags double transition!).
                        for info in env.values_mut() {
                            if let TypeExpr::Typestate(ref ts_name, ref v_name) = info.ty {
                                if ts_name == typestate && v_name != variant && !info.moved {
                                    info.moved = true;
                                    info.moved_line = Some(span.line);
                                    break;
                                }
                            }
                        }
                    } else {
                        self.error(
                            "UNKNOWN_VARIANT",
                            &f.name,
                            *span,
                            format!("typestate '{}' has no variant '{}'", typestate, variant),
                            vec![],
                        );
                    }
                } else {
                    self.error(
                        "UNKNOWN_TYPESTATE",
                        &f.name,
                        *span,
                        format!("undefined typestate '{}'", typestate),
                        vec![],
                    );
                }
                TypeExpr::Typestate(typestate.clone(), variant.clone())
            }
            Expr::Call { callee, args, span } => {
                // Builtin `secret(val)` helper for testing/wrapping Secret values
                if callee == "secret" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Secret("owner".into(), Box::new(inner));
                }
                if callee == "taint" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Tainted(Box::new(inner));
                }

                // Built-in test assertions: `assert(cond)` and `assert_eq(a, b)`
                if callee == "assert" && args.len() == 1 {
                    let cty = self.check_expr(
                        &args[0].expr,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Bool),
                        in_contract,
                    );
                    if cty != TypeExpr::Bool {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            args[0].span,
                            format!("assert expects bool, found {}", cty.display()),
                            vec![],
                        );
                    }
                    return TypeExpr::Unit;
                }
                if callee == "assert_eq" && args.len() == 2 {
                    let t0 = self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    let _ =
                        self.check_expr(&args[1].expr, f, active_tier, env, Some(&t0), in_contract);
                    return TypeExpr::Unit;
                }

                if let Some(target_fn) = self.fns.get(callee).cloned() {
                    self.check_callable_invocation(
                        callee,
                        &target_fn,
                        &target_fn.params,
                        args,
                        *span,
                        f,
                        active_tier,
                        env,
                        in_contract,
                    )
                } else if let Some(ef) = self.extern_fns.get(callee).cloned() {
                    if (ef.is_priv || ef.trusted_stdlib)
                        && !Self::same_module(&f.origin_module, &ef.origin_module)
                        && !self.diagnostics.iter().any(|d| {
                            d.code == "PRIVATE_SYMBOL_ACCESS"
                                && d.line == span.line
                                && d.col == span.col
                        })
                    {
                        self.error(
                            "PRIVATE_SYMBOL_ACCESS",
                            &f.name,
                            *span,
                            format!(
                                "cannot call private extern function '{}' outside its defining module",
                                callee
                            ),
                            vec!["use the public standard library wrapper instead".into()],
                        );
                    }
                    // Zero-Trust Safe FFI:
                    //   1. User `extern fn` ALWAYS requires `uses { Ffi }`.
                    //      Trusted stdlib `extern fn` requires its declared domain effects.
                    //   2. Return value is AUTOMATICALLY wrapped in `Tainted<T>`!
                    if ef.trusted_stdlib {
                        if let Some(ref effs) = ef.uses {
                            for eff in effs {
                                self.require_effect(eff, f, *span);
                            }
                        } else {
                            self.require_effect("Ffi", f, *span);
                        }
                    } else {
                        self.require_effect("Ffi", f, *span);
                    }
                    if args.len() != ef.params.len() {
                        self.error(
                            "ARG_COUNT_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "extern fn '{}' expects {} arguments, got {}",
                                callee,
                                ef.params.len(),
                                args.len()
                            ),
                            vec![],
                        );
                    }
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        if param.ty == TypeExpr::Named("HttpHandler".into()) {
                            self.check_http_handler_arg(arg, f, env);
                            continue;
                        }
                        let aty = self.check_expr(
                            &arg.expr,
                            f,
                            active_tier,
                            env,
                            Some(&param.ty),
                            in_contract,
                        );
                        if !self.type_assignable(&aty, &param.ty) {
                            self.error(
                                "FFI_ARG_TYPE",
                                &f.name,
                                arg.span,
                                format!(
                                    "extern {} expects {}, got {}",
                                    callee,
                                    param.ty.display(),
                                    aty.display()
                                ),
                                vec![],
                            );
                        }
                        if aty.is_secret() {
                            self.error(
                                "INFO_FLOW_SECRET_LEAK",
                                &f.name,
                                arg.span,
                                format!(
                                    "cannot pass Secret value ({}) across untrusted FFI boundary '{}'",
                                    aty.display(),
                                    callee
                                ),
                                vec!["use `audit declassify(...)` before passing secrets to FFI".into()],
                            );
                        }
                    }
                    if ef.ret_ty == TypeExpr::Unit {
                        TypeExpr::Unit
                    } else {
                        TypeExpr::Tainted(Box::new(ef.ret_ty))
                    }
                } else if let Some(cinfo) = env.get(callee).cloned() {
                    if let TypeExpr::Named(ref cname) = cinfo.ty {
                        if let Some(inner) = cname
                            .strip_prefix("__Closure<")
                            .and_then(|s| s.strip_suffix('>'))
                        {
                            if let Some((arity_s, ret_s)) = inner.split_once('|') {
                                let expected_arity: usize = arity_s.parse().unwrap_or(0);
                                if args.len() != expected_arity {
                                    self.error(
                                        "ARG_COUNT_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "closure '{}' expects {} argument(s), got {}",
                                            callee,
                                            expected_arity,
                                            args.len()
                                        ),
                                        vec![],
                                    );
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match ret_s {
                                    "i64" => TypeExpr::I64,
                                    "f64" => TypeExpr::F64,
                                    "bool" => TypeExpr::Bool,
                                    "str" => TypeExpr::Str,
                                    "unit" => TypeExpr::Unit,
                                    _ => TypeExpr::U64,
                                };
                            }
                        }
                    }
                    self.error(
                        "UNKNOWN_FUNCTION",
                        &f.name,
                        *span,
                        format!("undefined function '{}'", callee),
                        vec![],
                    );
                    TypeExpr::Unit
                } else {
                    self.error(
                        "UNKNOWN_FUNCTION",
                        &f.name,
                        *span,
                        format!("undefined function '{}'", callee),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                // Built-in system effects & table operations!
                match receiver.as_str() {
                    "Clock" => {
                        self.require_effect("Clock", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Rand" => {
                        self.require_effect("Rand", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Net" => {
                        self.require_effect("Net", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot transmit Secret value ({}) over network via Net.{}",
                                        aty.display(),
                                        method
                                    ),
                                    vec!["use `audit declassify(...)` at an explicit boundary"
                                        .into()],
                                );
                            }
                        }
                        match method.as_str() {
                            "send" => TypeExpr::Unit,
                            "node_id" | "http_serve" => TypeExpr::U64,
                            "http_get" | "http_post" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            _ => TypeExpr::U64,
                        }
                    }
                    "Str" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "len" | "byte_at" | "to_u64" => TypeExpr::U64,
                            "eq_slice" | "slice_eq" | "eq" | "contains" | "starts_with"
                            | "ends_with" => TypeExpr::Bool,
                            "concat" | "slice" | "trim" | "replace" => TypeExpr::Str,
                            _ => TypeExpr::U64,
                        }
                    }
                    "Time" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Fs" => {
                        self.require_effect("Fs", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot write Secret value ({}) to filesystem via Fs.{}",
                                        aty.display(),
                                        method
                                    ),
                                    vec!["use `audit declassify(...)` at an explicit boundary"
                                        .into()],
                                );
                            }
                        }
                        match method.as_str() {
                            "read_text" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            "write_text" => TypeExpr::Bool,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Io" => {
                        self.require_effect("Io", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "argc" | "check_z3_buf" => TypeExpr::U64,
                            "arg" | "read_file" | "read_sibling" => TypeExpr::Str,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Out" => {
                        self.require_effect("Out", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    "cannot emit Secret value into Out buffer".into(),
                                    vec![],
                                );
                            }
                        }
                        match method.as_str() {
                            "len" => TypeExpr::U64,
                            "snapshot" => TypeExpr::Str,
                            "write_file" | "write_exec_file" => TypeExpr::Bool,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Console" | "AuditLog" => {
                        self.require_effect(receiver, f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "information-flow policy violation: cannot emit Secret value ({}) to sink '{}.{}'",
                                        aty.display(),
                                        receiver,
                                        method
                                    ),
                                    vec![
                                        "remove secret field from log/console call".into(),
                                        "or wrap with `audit declassify(...)` if explicitly audited".into(),
                                    ],
                                );
                            }
                            if receiver == "AuditLog" && aty.is_tainted() {
                                self.error(
                                    "INFO_FLOW_TAINTED_SINK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot write Tainted value ({}) to AuditLog without sanitize(...)",
                                        aty.display()
                                    ),
                                    vec!["wrap untrusted input with `sanitize(...)`".into()],
                                );
                            }
                        }
                        if receiver == "AuditLog" {
                            TypeExpr::U64
                        } else {
                            TypeExpr::Unit
                        }
                    }
                    "Gpu" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "matmul_f32"
                            | "matmul_f16"
                            | "matmul_f16_relu"
                            | "matmul_f16_gelu"
                            | "rmsnorm"
                            | "mlp_f16"
                            | "softmax"
                            | "flash_attention_f16"
                            | "transformer_block_f16"
                            | "gemv_q4_f16" => TypeExpr::F64,
                            _ => TypeExpr::U64,
                        }
                    }
                    "Vec" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "new_f64" => TypeExpr::Named("Vec<f64>".into()),
                            "new_str" => TypeExpr::Named("Vec<str>".into()),
                            _ => {
                                if let Some(TypeExpr::Named(n)) = expected {
                                    if n.starts_with("Vec<") && n.ends_with('>') {
                                        return TypeExpr::Named(n.clone());
                                    }
                                }
                                TypeExpr::Named("Vec".into())
                            }
                        }
                    }
                    "Map" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if method == "new_str" {
                            TypeExpr::Named("Map<str,u64>".into())
                        } else if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Map<") || n == "StrMap" {
                                TypeExpr::Named(n.clone())
                            } else {
                                TypeExpr::Named("Map".into())
                            }
                        } else {
                            TypeExpr::Named("Map".into())
                        }
                    }
                    "StrMap" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Map<str,u64>".into())
                    }
                    "Channel" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Channel<") {
                                return TypeExpr::Named(n.clone());
                            }
                        }
                        TypeExpr::Named("Channel".into())
                    }
                    "Task" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "join_all" => TypeExpr::Unit,
                            _ => {
                                self.error(
                                    "UNKNOWN_METHOD",
                                    &f.name,
                                    *span,
                                    format!("Task has no method '{}'", method),
                                    vec![],
                                );
                                TypeExpr::Unit
                            }
                        }
                    }
                    "Tensor" => {
                        if method == "load_gguf" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Tensor".into())
                    }
                    "Arena" | "Mem" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    other => {
                        if let Some(vinfo) = env.get(other).cloned() {
                            if (method == "drop" || method == "__drop")
                                && self.custom_drop(&vinfo.ty).is_some()
                            {
                                self.error(
                                    "EXPLICIT_DROP",
                                    &f.name,
                                    *span,
                                    "Drop is called automatically at scope exit".into(),
                                    vec![],
                                );
                                return TypeExpr::Unit;
                            }
                            if method == "__drop" {
                                return TypeExpr::Unit;
                            }
                            if vinfo.moved && !in_contract {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *span,
                                    format!(
                                        "use of moved value '{}' in '{}.{}' (previously moved at line {})",
                                        other,
                                        other,
                                        method,
                                        vinfo.moved_line.unwrap_or(0)
                                    ),
                                    vec![format!(
                                        "'{}' transferred ownership via `take {}` and cannot be used afterward",
                                        other, other
                                    )],
                                );
                            }
                            if vinfo.ty == TypeExpr::Named("Vec".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::U64),
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set" | "pop")
                                    && !vinfo.mutable
                                {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" | "set_unchecked" => TypeExpr::Unit,
                                    "get" | "get_unchecked" | "len" | "pop" | "sum" | "fold" => {
                                        TypeExpr::U64
                                    }
                                    "map" | "filter" => TypeExpr::Named("Vec".into()),
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Map".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::U64),
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "set" | "remove") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Map",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Map.new();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "set" => TypeExpr::Unit,
                                    "get" | "len" => TypeExpr::U64,
                                    "has" | "remove" => TypeExpr::Bool,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Map has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Vec<f64>".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec<f64>",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new_f64();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" | "set_unchecked" => TypeExpr::Unit,
                                    "get" | "get_unchecked" | "sum" => TypeExpr::F64,
                                    "len" => TypeExpr::U64,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec<f64> has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Vec<str>".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec<str>",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new_str();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" => TypeExpr::Unit,
                                    "get" => TypeExpr::Str,
                                    "len" => TypeExpr::U64,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec<str> has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if let TypeExpr::Named(ref vn) = vinfo.ty {
                                if vn.starts_with("Vec<")
                                    && vn.ends_with('>')
                                    && vn != "Vec<f64>"
                                    && vn != "Vec<str>"
                                {
                                    let elem_name = vn[4..vn.len() - 1].to_string();
                                    let elem_ty = TypeExpr::Named(elem_name);
                                    for a in args {
                                        self.check_expr(
                                            &a.expr,
                                            f,
                                            active_tier,
                                            env,
                                            None,
                                            in_contract,
                                        );
                                    }
                                    if matches!(method.as_str(), "push" | "set" | "set_unchecked")
                                        && !vinfo.mutable
                                    {
                                        self.error(
                                            "IMMUTABLE_MUTATION",
                                            &f.name,
                                            *span,
                                            format!(
                                                "cannot call mutating method '{}.{}' on immutable {}",
                                                other, method, vn
                                            ),
                                            vec![format!("declare `let mut {} = ...;`", other)],
                                        );
                                    }
                                    return match method.as_str() {
                                        "push" | "set" | "set_unchecked" | "__drop" => {
                                            TypeExpr::Unit
                                        }
                                        "get" | "get_unchecked" => elem_ty,
                                        "len" => TypeExpr::U64,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", vn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if let TypeExpr::Named(ref mn) = vinfo.ty {
                                if let Some((kty, vty)) = parse_map_kv_tys(mn) {
                                    if method == "set" {
                                        if let Some(ka) = args.first() {
                                            let kt = self.check_expr(
                                                &ka.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&kty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&kt, &kty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    ka.span,
                                                    format!(
                                                        "Map key type mismatch: expected {}, found {}",
                                                        kty.display(),
                                                        kt.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                        if let Some(va) = args.get(1) {
                                            let vt = self.check_expr(
                                                &va.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&vty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&vt, &vty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    va.span,
                                                    format!(
                                                        "Map value type mismatch: expected {}, found {}",
                                                        vty.display(),
                                                        vt.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                    } else {
                                        for a in args {
                                            self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&kty),
                                                in_contract,
                                            );
                                        }
                                    }
                                    if matches!(method.as_str(), "set" | "remove") && !vinfo.mutable
                                    {
                                        self.error(
                                            "IMMUTABLE_MUTATION",
                                            &f.name,
                                            *span,
                                            format!(
                                                "cannot call mutating method '{}.{}' on immutable {}",
                                                other, method, mn
                                            ),
                                            vec![format!("declare `let mut {} = {}.new();`", other, mn)],
                                        );
                                    }
                                    return match method.as_str() {
                                        "set" => TypeExpr::Unit,
                                        "get" => vty,
                                        "len" => TypeExpr::U64,
                                        "has" | "remove" => TypeExpr::Bool,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", mn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if let TypeExpr::Named(ref cn) = vinfo.ty {
                                if let Some(elem_ty) = parse_channel_elem_ty(cn) {
                                    if method == "send" {
                                        if let Some(a) = args.first() {
                                            let aty = self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&elem_ty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&aty, &elem_ty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    a.span,
                                                    format!(
                                                        "Channel send type mismatch: expected {}, found {}",
                                                        elem_ty.display(),
                                                        aty.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                            if self.is_non_channel_owned_handle_ty(&elem_ty) {
                                                if !matches!(
                                                    Self::peel_transparent_expr(&a.expr),
                                                    Expr::Var(_, _)
                                                ) && self.expr_may_borrow_handle(&a.expr, env)
                                                {
                                                    self.error(
                                                        "MVS_MOVE_FROM_BORROW",
                                                        &f.name,
                                                        a.span,
                                                        format!(
                                                            "cannot transfer ownership of borrowed container element into '{}'",
                                                            other
                                                        ),
                                                        vec![],
                                                    );
                                                } else if a.mode != ParamMode::Take {
                                                    if let Some(vn) = expr_root_var(&a.expr) {
                                                        self.error(
                                                            "CONCURRENT_SEND_REQUIRES_TAKE",
                                                            &f.name,
                                                            a.span,
                                                            format!(
                                                                "sending owned heap handle '{}' ({}) over '{}' requires explicit ownership transfer `take {}` (prevents cross-thread data race & double-free!)",
                                                                vn,
                                                                elem_ty.display(),
                                                                other,
                                                                vn
                                                            ),
                                                            vec![format!("{}.send(take {})", other, vn)],
                                                        );
                                                    }
                                                } else if let Some(vn) = expr_root_var(&a.expr) {
                                                    let not_owned = env
                                                        .get(&vn)
                                                        .filter(|si| !si.owned)
                                                        .map(|si| si.ty.display());
                                                    if let Some(ty_disp) = not_owned {
                                                        self.error(
                                                            "MVS_MOVE_FROM_BORROW",
                                                            &f.name,
                                                            a.span,
                                                            format!(
                                                                "cannot transfer ownership via `take {}` into '{}' because '{}' is borrowed",
                                                                vn, other, vn
                                                            ),
                                                            vec![format!(
                                                                "accept parameter as `take {}: {}`",
                                                                vn, ty_disp
                                                            )],
                                                        );
                                                    } else {
                                                        self.mark_var_moved(env, &vn, a.span.line);
                                                    }
                                                }
                                            } else if a.mode == ParamMode::Take {
                                                if let Some(vn) = expr_root_var(&a.expr) {
                                                    self.mark_var_moved(env, &vn, a.span.line);
                                                }
                                            }
                                        }
                                    } else {
                                        for a in args {
                                            self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                None,
                                                in_contract,
                                            );
                                        }
                                    }
                                    return match method.as_str() {
                                        "send" | "__retain" => TypeExpr::Unit,
                                        "recv" => elem_ty,
                                        "len" => TypeExpr::U64,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", cn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if vinfo.ty == TypeExpr::Named("Tensor".into()) {
                                if method == "save_gguf" {
                                    self.require_effect("Fs", f, *span);
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "rows" | "cols" | "argmax" => TypeExpr::U64,
                                    "save_gguf" => TypeExpr::Bool,
                                    "get" | "sum" | "mse_loss" => TypeExpr::F64,
                                    "set" | "sgd_step" => TypeExpr::Unit,
                                    "add" | "matmul" | "gelu" | "softmax" | "rmsnorm"
                                    | "backward_mse" | "linear_backward_w" | "quantize_q4"
                                    | "matmul_q4" | "transpose" | "silu" | "rope" => {
                                        TypeExpr::Named("Tensor".into())
                                    }
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Tensor has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            // Trait-bounded generic type parameter method call (`fn f<T: Area>(x: T) { x.area() }`)
                            if let TypeExpr::Named(ref tp) = vinfo.ty {
                                if self.active_type_params.contains(tp) {
                                    let bounds = self
                                        .active_type_bounds
                                        .get(tp)
                                        .cloned()
                                        .unwrap_or_default();
                                    let mut found_sig = None;
                                    for tr_name in &bounds {
                                        if let Some(tr_def) = self.traits.get(tr_name) {
                                            if let Some(msig) =
                                                tr_def.methods.iter().find(|m| m.name == *method)
                                            {
                                                found_sig = Some(msig.clone());
                                                break;
                                            }
                                        }
                                    }
                                    if let Some(msig) = found_sig {
                                        let mut self_subst = BTreeMap::new();
                                        self_subst.insert(
                                            "Self".to_string(),
                                            TypeExpr::Named(tp.clone()),
                                        );
                                        let expected_params = if msig
                                            .params
                                            .first()
                                            .is_some_and(|p| p.name == "self")
                                        {
                                            &msig.params[1..]
                                        } else {
                                            &msig.params[..]
                                        };
                                        if args.len() != expected_params.len() {
                                            self.error(
                                                "ARG_COUNT_MISMATCH",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "trait method '{}.{}' expects {} arguments, got {}",
                                                    tp,
                                                    method,
                                                    expected_params.len(),
                                                    args.len()
                                                ),
                                                vec![],
                                            );
                                        }
                                        for (arg, param) in args.iter().zip(expected_params.iter())
                                        {
                                            let pty = subst_type_expr(&param.ty, &self_subst);
                                            let aty = self.check_expr(
                                                &arg.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&pty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&aty, &pty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    arg.span,
                                                    format!(
                                                        "argument '{}' expects {}, found {}",
                                                        param.name,
                                                        pty.display(),
                                                        aty.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                        return subst_type_expr(&msig.ret_ty, &self_subst);
                                    } else {
                                        self.error(
                                            "TRAIT_BOUND_MISSING_METHOD",
                                            &f.name,
                                            *span,
                                            format!(
                                                "type parameter '{}' has no trait bound providing method '{}'",
                                                tp, method
                                            ),
                                            vec![format!(
                                                "add a trait bound `fn {}<{}: SomeTrait>(...)` defining `{}`",
                                                f.name, tp, method
                                            )],
                                        );
                                        return TypeExpr::Unit;
                                    }
                                }
                            }
                            let resolved_recv_ty = self.resolve_alias(&vinfo.ty).clone();
                            let receiver_named = match &resolved_recv_ty {
                                TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
                                _ => None,
                            };
                            if let Some(ref tname) = receiver_named {
                                if let Some(mf) = self
                                    .impl_methods
                                    .get(&(tname.clone(), method.clone()))
                                    .cloned()
                                {
                                    let has_self =
                                        mf.params.first().is_some_and(|p| p.name == "self");
                                    if !has_self {
                                        self.error(
                                            "STATIC_METHOD_ON_INSTANCE",
                                            &f.name,
                                            *span,
                                            format!(
                                                "method '{}.{}' does not take `self` and must be called on type '{}'",
                                                tname, method, tname
                                            ),
                                            vec![format!("call `{}.{}(...)` instead", tname, method)],
                                        );
                                    } else if let Some(self_param) = mf.params.first() {
                                        if self_param.mode == ParamMode::Mut && !vinfo.mutable {
                                            self.error(
                                                "IMMUTABLE_MUTATION",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "cannot call `mut self` method '{}.{}' on immutable binding '{}'",
                                                    tname, method, other
                                                ),
                                                vec![format!("declare `mut {}`", other)],
                                            );
                                        }
                                        if self_param.mode == ParamMode::Take {
                                            if !vinfo.owned
                                                && self.is_owned_heap_handle_ty(&vinfo.ty)
                                            {
                                                self.error(
                                                    "MVS_MOVE_FROM_BORROW",
                                                    &f.name,
                                                    *span,
                                                    format!(
                                                        "cannot call `take self` method '{}.{}' on borrowed '{}'",
                                                        tname, method, other
                                                    ),
                                                    vec![],
                                                );
                                            }
                                            self.mark_var_moved(env, other, span.line);
                                        }
                                    }
                                    let expected_params = if has_self {
                                        &mf.params[1..]
                                    } else {
                                        &mf.params[..]
                                    };
                                    let cname = format!("{}.{}", tname, method);
                                    return self.check_callable_invocation(
                                        &cname,
                                        &mf,
                                        expected_params,
                                        args,
                                        *span,
                                        f,
                                        active_tier,
                                        env,
                                        in_contract,
                                    );
                                }
                            }
                        }
                        if let Some(mf) = self
                            .impl_methods
                            .get(&(other.to_string(), method.clone()))
                            .cloned()
                        {
                            if mf.params.first().is_none_or(|p| p.name != "self") {
                                let cname = format!("{}.{}", other, method);
                                return self.check_callable_invocation(
                                    &cname,
                                    &mf,
                                    &mf.params,
                                    args,
                                    *span,
                                    f,
                                    active_tier,
                                    env,
                                    in_contract,
                                );
                            }
                        }
                        if let Some(eff_def) = self.effects.get(other).cloned() {
                            self.require_effect(other, f, *span);
                            if let Some(op) = eff_def.ops.iter().find(|o| o.name == *method) {
                                if args.len() != op.params.len() {
                                    self.error(
                                        "ARG_COUNT_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "effect op '{}.{}' expects {} arguments, got {}",
                                            other,
                                            method,
                                            op.params.len(),
                                            args.len()
                                        ),
                                        vec![],
                                    );
                                }
                                for (arg, param) in args.iter().zip(op.params.iter()) {
                                    let aty = self.check_expr(
                                        &arg.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&param.ty),
                                        in_contract,
                                    );
                                    if !self.type_assignable(&aty, &param.ty) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            arg.span,
                                            format!(
                                                "effect op '{}.{}' parameter '{}' expects {}, found {}",
                                                other,
                                                method,
                                                param.name,
                                                param.ty.display(),
                                                aty.display()
                                            ),
                                            vec![],
                                        );
                                    }
                                }
                                op.ret_ty.clone()
                            } else {
                                self.error(
                                    "UNKNOWN_EFFECT_OP",
                                    &f.name,
                                    *span,
                                    format!("effect '{}' has no operation '{}'", other, method),
                                    vec![],
                                );
                                TypeExpr::Unit
                            }
                        } else if self.tables.contains_key(other) {
                            self.check_effect_and_tier_for_table(other, f, active_tier, *span);
                            let is_col_op = matches!(
                                method.as_str(),
                                "sum"
                                    | "add_all"
                                    | "map_gpu"
                                    | "map_reduce_sum_gpu"
                                    | "gpu_apply"
                                    | "gpu_apply2"
                            );
                            for (aidx, a) in args.iter().enumerate() {
                                if is_col_op && (aidx == 0 || (method == "gpu_apply2" && aidx == 1))
                                {
                                    if let Expr::Var(col_name, cspan) = &a.expr {
                                        let _ = self
                                            .lookup_table_field(other, col_name, &f.name, *cspan);
                                        continue;
                                    }
                                }
                                if (method == "gpu_apply" && aidx == 1)
                                    || (method == "gpu_apply2" && aidx == 2)
                                {
                                    if let Expr::Var(gpu_fn_name, gspan) = &a.expr {
                                        if let Some(gfn) = self.fns.get(gpu_fn_name).cloned() {
                                            if gfn.tier != Tier::Gpu {
                                                self.error(
                                                    "GPU_FN_REQUIRED",
                                                    &f.name,
                                                    *gspan,
                                                    format!(
                                                        "gpu_apply requires a `@gpu fn`, but '{}' is {}",
                                                        gpu_fn_name,
                                                        gfn.tier.as_str()
                                                    ),
                                                    vec![format!("annotate `{}` with `@gpu`", gpu_fn_name)],
                                                );
                                            }
                                            if !gfn.uses.is_empty() {
                                                self.error(
                                                    "GPU_FN_IMPURE",
                                                    &f.name,
                                                    *gspan,
                                                    format!(
                                                        "@gpu fn '{}' must be pure (cannot declare `uses {{ ... }}`)",
                                                        gpu_fn_name
                                                    ),
                                                    vec!["remove side effects from @gpu kernel function".into()],
                                                );
                                            }
                                        } else {
                                            self.error(
                                                "UNKNOWN_FUNCTION",
                                                &f.name,
                                                *gspan,
                                                format!(
                                                    "undefined @gpu function '{}'",
                                                    gpu_fn_name
                                                ),
                                                vec![],
                                            );
                                        }
                                        continue;
                                    }
                                }
                                let aty = self.check_expr(
                                    &a.expr,
                                    f,
                                    active_tier,
                                    env,
                                    None,
                                    in_contract,
                                );
                                if aty.is_tainted() {
                                    self.error(
                                        "INFO_FLOW_TAINTED_SINK",
                                        &f.name,
                                        a.span,
                                        format!(
                                            "cannot pass Tainted value ({}) into table '{}.{}'",
                                            aty.display(),
                                            other,
                                            method
                                        ),
                                        vec!["sanitize untrusted input first".into()],
                                    );
                                }
                            }
                            match method.as_str() {
                                "insert" => TypeExpr::Key(other.into()),
                                "len" | "sum" | "map_reduce_sum_gpu" => TypeExpr::U64,
                                "exists" => TypeExpr::Bool,
                                "reserve" | "fill_seq" | "add_all" | "map_gpu" | "gpu_apply"
                                | "clear" => TypeExpr::Unit,
                                _ => TypeExpr::Unit,
                            }
                        } else if other.starts_with("Vec<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            let inner = &other[4..other.len() - 1];
                            if inner == "u64" {
                                TypeExpr::Named("Vec".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else if other.starts_with("Channel<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            let inner = &other[8..other.len() - 1];
                            if inner == "u64" {
                                TypeExpr::Named("Channel".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else if other.starts_with("Map<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            if other == "Map<u64,u64>" {
                                TypeExpr::Named("Map".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else {
                            self.error(
                                "UNKNOWN_RECEIVER",
                                &f.name,
                                *span,
                                format!("unknown effect or table '{}.{}'", other, method),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                }
            }
            Expr::Declassify { expr: inner, .. } => {
                let ity = self.check_expr(inner, f, active_tier, env, None, in_contract);
                match ity {
                    TypeExpr::Secret(_, t) => *t,
                    other => other,
                }
            }
            Expr::Sanitize { expr: inner, .. } => {
                let ity = self.check_expr(inner, f, active_tier, env, None, in_contract);
                match ity {
                    TypeExpr::Tainted(t) => *t,
                    other => other,
                }
            }
            Expr::TierRpc { tier, body, span } => {
                let rty = self.check_block(body, f, *tier, &mut env.clone(), expected);
                if active_tier == Tier::Client && *tier == Tier::Server && rty.is_secret() {
                    self.error(
                        "TIER_SECRET_CROSSING",
                        &f.name,
                        *span,
                        format!(
                            "@server RPC boundary cannot return Secret value ({}) to @client without `audit declassify(...)`",
                            rty.display()
                        ),
                        vec!["return a non-secret projection or explicitly call `audit declassify(...)`".into()],
                    );
                }
                rty
            }
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => self.check_match_expr(
                scrutinee,
                arms,
                *span,
                f,
                active_tier,
                env,
                expected,
                in_contract,
                false,
            ),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                let cty = self.check_expr(
                    cond,
                    f,
                    active_tier,
                    env,
                    Some(&TypeExpr::Bool),
                    in_contract,
                );
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("if condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                let base_moved = self.moved_bindings.clone();
                let mut then_env = env.clone();
                self.moved_bindings = base_moved.clone();
                let t1 = self.check_block(then_blk, f, active_tier, &mut then_env, expected);
                if let Some(ref tail) = then_blk.tail {
                    if self.is_owned_heap_handle_ty(&t1) {
                        match Self::peel_transparent_expr(tail) {
                            Expr::Var(vn, vspan) => {
                                if let Some(vinfo) = then_env.get(vn).cloned() {
                                    if !vinfo.owned {
                                        self.error(
                                            "MVS_BORROW_ESCAPE_RETURN",
                                            &f.name,
                                            *vspan,
                                            format!(
                                                "cannot return borrowed handle '{}' ({}) from branch; ownership must be transferred via `take`",
                                                vn,
                                                vinfo.ty.display()
                                            ),
                                            vec![format!(
                                                "change parameter signature to `take {}: {}`",
                                                vn,
                                                vinfo.ty.display()
                                            )],
                                        );
                                    }
                                }
                                self.mark_var_moved(&mut then_env, vn, vspan.line);
                            }
                            Expr::FieldAccess { .. } => {
                                self.error(
                                    "DROP_ALIAS",
                                    &f.name,
                                    tail.span(),
                                    "cannot move an owned field out of its enclosing struct".into(),
                                    vec![],
                                );
                            }
                            _ => {}
                        }
                    }
                }
                let then_moved = self.moved_bindings.clone();

                let mut else_env = env.clone();
                self.moved_bindings = base_moved.clone();
                let t2 = self.check_block(else_blk, f, active_tier, &mut else_env, expected);
                if let Some(ref tail) = else_blk.tail {
                    if self.is_owned_heap_handle_ty(&t2) {
                        match Self::peel_transparent_expr(tail) {
                            Expr::Var(vn, vspan) => {
                                if let Some(vinfo) = else_env.get(vn).cloned() {
                                    if !vinfo.owned {
                                        self.error(
                                            "MVS_BORROW_ESCAPE_RETURN",
                                            &f.name,
                                            *vspan,
                                            format!(
                                                "cannot return borrowed handle '{}' ({}) from branch; ownership must be transferred via `take`",
                                                vn,
                                                vinfo.ty.display()
                                            ),
                                            vec![format!(
                                                "change parameter signature to `take {}: {}`",
                                                vn,
                                                vinfo.ty.display()
                                            )],
                                        );
                                    }
                                }
                                self.mark_var_moved(&mut else_env, vn, vspan.line);
                            }
                            Expr::FieldAccess { .. } => {
                                self.error(
                                    "DROP_ALIAS",
                                    &f.name,
                                    tail.span(),
                                    "cannot move an owned field out of its enclosing struct".into(),
                                    vec![],
                                );
                            }
                            _ => {}
                        }
                    }
                }
                let else_moved = self.moved_bindings.clone();

                let then_term = block_always_terminates(then_blk);
                let else_term = block_always_terminates(else_blk);
                if !then_term && !else_term && !self.types_branch_compatible(&t1, &t2) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "if branches have incompatible types: {} vs {}",
                            t1.display(),
                            t2.display()
                        ),
                        vec![],
                    );
                }
                self.moved_bindings = base_moved;
                if !then_term {
                    for (bid, line) in &then_moved {
                        self.moved_bindings.entry(*bid).or_insert(*line);
                    }
                }
                if !else_term {
                    for (bid, line) in &else_moved {
                        self.moved_bindings.entry(*bid).or_insert(*line);
                    }
                }
                self.sync_env_moved(env);
                if then_term && else_term {
                    for v in env.values_mut() {
                        v.moved = true;
                    }
                }
                match (then_term, else_term) {
                    (true, false) => t2,
                    (false, false) => self.join_branch_types(t1, t2),
                    _ => t1,
                }
            }
            Expr::Handle {
                body,
                effect,
                arms,
                span,
            } => {
                if let Some(eff_def) = self.effects.get(effect).cloned() {
                    let handled_ops: BTreeSet<String> =
                        arms.iter().map(|a| a.op_name.clone()).collect();
                    let missing: Vec<String> = eff_def
                        .ops
                        .iter()
                        .filter(|o| !handled_ops.contains(&o.name))
                        .map(|o| o.name.clone())
                        .collect();
                    if !missing.is_empty() {
                        self.error(
                            "EFFECT_HANDLER_NON_EXHAUSTIVE",
                            &f.name,
                            *span,
                            format!(
                                "handler for effect '{}' is missing operations: [{}]",
                                effect,
                                missing.join(", ")
                            ),
                            vec!["handle every operation declared in the effect".into()],
                        );
                    }
                    for arm in arms {
                        if let Some(op) = eff_def.ops.iter().find(|o| o.name == arm.op_name) {
                            let mut arm_env = env.clone();
                            for (pname, op_param) in arm.params.iter().zip(op.params.iter()) {
                                let vi = self.new_var(op_param.ty.clone(), false, false, true);
                                arm_env.insert(pname.clone(), vi);
                            }
                            let aty = self.check_expr(
                                &arm.body,
                                f,
                                active_tier,
                                &mut arm_env,
                                Some(&op.ret_ty),
                                in_contract,
                            );
                            if !self.type_assignable(&aty, &op.ret_ty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    arm.span,
                                    format!(
                                        "handler arm '{}.{}' must return {}, found {}",
                                        effect,
                                        arm.op_name,
                                        op.ret_ty.display(),
                                        aty.display()
                                    ),
                                    vec![],
                                );
                            }
                        } else {
                            self.error(
                                "UNKNOWN_EFFECT_OP",
                                &f.name,
                                arm.span,
                                format!(
                                    "handler arm '{}' is not an operation of effect '{}'",
                                    arm.op_name, effect
                                ),
                                vec![],
                            );
                        }
                    }
                } else {
                    self.error(
                        "UNKNOWN_EFFECT",
                        &f.name,
                        *span,
                        format!("cannot handle unknown effect '{}'", effect),
                        vec![],
                    );
                }
                self.handled_effects.push(effect.clone());
                let res_ty = self.check_expr(body, f, active_tier, env, expected, in_contract);
                self.handled_effects.pop();
                res_ty
            }
            Expr::Closure { params, body, .. } => {
                let mut cenv = env.clone();
                for p in params {
                    let vi = self.new_var(TypeExpr::U64, false, false, true);
                    cenv.insert(p.clone(), vi);
                }
                let ret_ty = self.check_expr(body, f, active_tier, &mut cenv, None, in_contract);
                TypeExpr::Named(format!("__Closure<{}|{}>", params.len(), ret_ty.display()))
            }
            Expr::Comptime { expr: inner, .. } => {
                let pure_fn = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    is_priv: false,
                    origin_module: f.origin_module.clone(),
                    name: f.name.clone(),
                    type_params: f.type_params.clone(),
                    type_bounds: f.type_bounds.clone(),
                    params: Vec::new(),
                    ret_ty: f.ret_ty.clone(),
                    uses: Vec::new(),
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: Vec::new(),
                        tail: None,
                        span: f.span,
                    },
                    span: f.span,
                };
                let saved_handled = std::mem::take(&mut self.handled_effects);
                let prev_diag = self.diagnostics.len();
                let ty = self.check_expr(
                    inner,
                    &pure_fn,
                    Tier::Shared,
                    &mut env.clone(),
                    expected,
                    false,
                );
                self.handled_effects = saved_handled;
                for d in &mut self.diagnostics[prev_diag..] {
                    if d.code == "UNDECLARED_EFFECT" {
                        d.code = "COMPTIME_IMPURE".into();
                        d.message = format!(
                            "comptime(...) must be pure (cannot invoke side effects at compile time): {}",
                            d.message
                        );
                    }
                }
                ty
            }
            Expr::Try { expr: inner, .. } => {
                self.check_expr(inner, f, active_tier, env, expected, in_contract)
            }
            Expr::FormatStr { parts, span } => {
                let mut any_tainted = false;
                for p in parts {
                    if let FormatPart::Expr(pe) = p {
                        let pty = self.check_expr(pe, f, active_tier, env, None, in_contract);
                        if pty.is_secret() {
                            self.error(
                                "INFO_FLOW_SECRET_LEAK",
                                &f.name,
                                *span,
                                format!(
                                    "cannot interpolate Secret value ({}) into format string without `audit declassify(...)`",
                                    pty.display()
                                ),
                                vec![],
                            );
                        }
                        if pty.is_tainted() {
                            any_tainted = true;
                        }
                    }
                }
                if any_tainted {
                    TypeExpr::Tainted(Box::new(TypeExpr::Str))
                } else {
                    TypeExpr::Str
                }
            }
            Expr::VecLit { elems, .. } => {
                let mut elem_ty: Option<TypeExpr> = None;
                for el in elems {
                    let t = self.check_expr(el, f, active_tier, env, None, in_contract);
                    if elem_ty.is_none() {
                        elem_ty = Some(t);
                    }
                }
                match elem_ty {
                    Some(TypeExpr::F64) => TypeExpr::Named("Vec<f64>".into()),
                    Some(TypeExpr::Str) => TypeExpr::Named("Vec<str>".into()),
                    Some(TypeExpr::Named(ref s)) if self.structs.contains_key(s) => {
                        TypeExpr::Named(format!("Vec<{}>", s))
                    }
                    _ => {
                        if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Vec<") && n.ends_with('>') {
                                return TypeExpr::Named(n.clone());
                            }
                        }
                        TypeExpr::Named("Vec".into())
                    }
                }
            }
        }
    }
}
