use super::*;

impl Checker {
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
                self.lookup_field_type(&bty, field, &f.name, *span)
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
                    for (fname, fexpr) in fields {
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
                                        root, callee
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
                                    root, callee
                                ),
                                vec![],
                            );
                        }
                        all_roots.insert(root);
                    }
                }

                if let Some(target_fn) = self.fns.get(callee).cloned() {
                    // Check Tier boundary!
                    if active_tier == Tier::Client && target_fn.tier == Tier::Server {
                        self.error(
                            "TIER_BOUNDARY_VIOLATION",
                            &f.name,
                            *span,
                            format!(
                                "@client code cannot directly call @server function '{}'",
                                callee
                            ),
                            vec![format!(
                                "wrap the call in an explicit RPC boundary: `@server {{ {}(...) }}`",
                                callee
                            )],
                        );
                    }
                    // Check Effects propagation (discharged if handled in enclosing `handle ... with Eff`)
                    for eff in &target_fn.uses {
                        if !f.uses.contains(eff) && !self.handled_effects.contains(eff) {
                            self.error(
                                "UNDECLARED_EFFECT",
                                &f.name,
                                *span,
                                format!(
                                    "calling '{}' requires effect '{}', which is not declared in '{}'`s `uses {{ ... }}`",
                                    callee, eff, f.name
                                ),
                                vec![format!("add `{}` to `uses {{ ... }}` on function '{}'", eff, f.name)],
                            );
                        }
                    }
                    // Check Failures propagation
                    for err in &target_fn.fails {
                        if !f.fails.contains(err) {
                            self.error(
                                "UNDECLARED_FAILURE",
                                &f.name,
                                *span,
                                format!(
                                    "calling '{}' may fail with '{}', not declared in '{}'`s `fails {{ ... }}`",
                                    callee, err, f.name
                                ),
                                vec![format!("add `{}` to `fails {{ ... }}` on function '{}'", err, f.name)],
                            );
                        }
                    }
                    // Check argument count, modes, types, and moves
                    if args.len() != target_fn.params.len() {
                        self.error(
                            "ARG_COUNT_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "function '{}' expects {} arguments, got {}",
                                callee,
                                target_fn.params.len(),
                                args.len()
                            ),
                            vec![],
                        );
                    }
                    let mut generic_subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
                    for (arg, param) in args.iter().zip(target_fn.params.iter()) {
                        if param.mode == ParamMode::Mut && arg.mode != ParamMode::Mut {
                            self.error(
                                "MVS_MISSING_MUT",
                                &f.name,
                                arg.span,
                                format!(
                                    "parameter '{}' of '{}' requires explicit `mut` at call site",
                                    param.name, callee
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
                                    param.name, callee
                                ),
                                vec![format!("pass argument as `take {}`", fmt::format_expr(&arg.expr))],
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
                                vec!["use `audit declassify(...)` at an audited boundary if intentional".into()],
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
                        // Check mutability if passing `mut x`
                        if arg.mode == ParamMode::Mut {
                            if let Some(root) = expr_root_var(&arg.expr) {
                                if let Some(info) = env.get(&root) {
                                    if !info.mutable {
                                        self.error(
                                            "MVS_IMMUTABLE_BORROW_AS_MUT",
                                            &f.name,
                                            arg.span,
                                            format!(
                                                "cannot pass immutable variable '{}' as `mut`",
                                                root
                                            ),
                                            vec![format!("declare '{}' as `mut`", root)],
                                        );
                                    }
                                }
                            }
                        }
                        // Record ownership move if `take` (and reject moving from a non-owned borrow!)
                        if param.mode == ParamMode::Take || arg.mode == ParamMode::Take {
                            if let Expr::Var(vname, vspan) = &arg.expr {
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
                                if let Some(info) = env.get_mut(vname) {
                                    info.moved = true;
                                    info.moved_line = Some(vspan.line);
                                }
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
                                    *span,
                                    format!(
                                        "type '{}' does not satisfy trait bound `{}: {}` required by '{}'",
                                        cty_name, tp, req_trait, callee
                                    ),
                                    vec![format!("add `impl {} for {} {{ ... }}`", req_trait, cty_name)],
                                );
                            }
                        }
                    }
                    subst_type_expr(&target_fn.ret_ty, &generic_subst)
                } else if let Some(ef) = self.extern_fns.get(callee).cloned() {
                    // Zero-Trust Safe FFI:
                    //   1. Caller MUST explicitly declare `uses { Ffi }`
                    //   2. Return value is AUTOMATICALLY wrapped in `Tainted<T>`!
                    self.require_effect("Ffi", f, *span);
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
                    "Json" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "parse" => TypeExpr::Named("JsonDoc".into()),
                            "get_u64" => TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                            "get_str" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            _ => TypeExpr::Tainted(Box::new(TypeExpr::U64)),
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
                    name if crate::stdlib::Resource::constructor(name, method).is_some() => {
                        if method == "open" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named(name.into())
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
                                                if a.mode != ParamMode::Take {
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
                                                    if let Some(src_info) = env.get_mut(&vn) {
                                                        if !src_info.owned {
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
                                                                    vn,
                                                                    src_info.ty.display()
                                                                )],
                                                            );
                                                        } else {
                                                            src_info.moved = true;
                                                            src_info.moved_line = Some(a.span.line);
                                                        }
                                                    }
                                                }
                                            } else if a.mode == ParamMode::Take {
                                                if let Some(vn) = expr_root_var(&a.expr) {
                                                    if let Some(src_info) = env.get_mut(&vn) {
                                                        src_info.moved = true;
                                                        src_info.moved_line = Some(a.span.line);
                                                    }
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
                            if let TypeExpr::Named(name) = &vinfo.ty {
                                if let Some(kind) = crate::stdlib::Resource::named(name) {
                                    use crate::stdlib::Resource;
                                    match (kind, method.as_str()) {
                                        (Resource::HttpRouter, "serve" | "serve_async") => {
                                            self.require_effect("Net", f, *span)
                                        }
                                        (Resource::Gguf, "save") => {
                                            self.require_effect("Fs", f, *span)
                                        }
                                        _ => {}
                                    }
                                    if kind == Resource::HttpRouter && method == "route_fn" {
                                        if args.len() != 3 {
                                            self.error(
                                            "ARG_COUNT_MISMATCH",
                                            &f.name,
                                            *span,
                                            format!(
                                                "HttpRouter.route_fn expects 3 arguments (method, path, handler_fn), got {}",
                                                args.len()
                                            ),
                                            vec![],
                                        );
                                            return TypeExpr::Unit;
                                        }
                                        self.check_expr(
                                            &args[0].expr,
                                            f,
                                            active_tier,
                                            env,
                                            Some(&TypeExpr::Str),
                                            in_contract,
                                        );
                                        self.check_expr(
                                            &args[1].expr,
                                            f,
                                            active_tier,
                                            env,
                                            Some(&TypeExpr::Str),
                                            in_contract,
                                        );
                                        match &args[2].expr {
                                            Expr::Var(hname, hspan) => {
                                                if let Some(hf) = self.fns.get(hname).cloned() {
                                                    let sig_ok = hf.params.len() == 2
                                                        && hf.params[0].ty == TypeExpr::Str
                                                        && hf.params[1].ty == TypeExpr::Str
                                                        && hf.ret_ty == TypeExpr::Str;
                                                    if !sig_ok {
                                                        self.error(
                                                        "ROUTE_FN_SIGNATURE_MISMATCH",
                                                        &f.name,
                                                        *hspan,
                                                        format!(
                                                            "HttpRouter.route_fn handler '{}' must have signature fn(param: str, body: str) -> str",
                                                            hname
                                                        ),
                                                        vec![format!(
                                                            "declare `fn {}(param: str, body: str) -> str`",
                                                            hname
                                                        )],
                                                    );
                                                    }
                                                } else {
                                                    self.error(
                                                    "ROUTE_FN_UNKNOWN_HANDLER",
                                                    &f.name,
                                                    *hspan,
                                                    format!(
                                                        "HttpRouter.route_fn handler '{}' is not a defined function",
                                                        hname
                                                    ),
                                                    vec![],
                                                );
                                                }
                                            }
                                            other_expr => {
                                                self.error(
                                                "ROUTE_FN_INVALID_HANDLER",
                                                &f.name,
                                                other_expr.span(),
                                                "HttpRouter.route_fn 3rd argument must be a function name".into(),
                                                vec![],
                                            );
                                            }
                                        }
                                        return TypeExpr::Unit;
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
                                    return kind.result_type(method).unwrap_or_else(|| {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("{} has no method '{}'", name, method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    });
                                }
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
                            let receiver_named = match &vinfo.ty {
                                TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
                                _ => None,
                            };
                            if let Some(ref tname) = receiver_named {
                                if let Some(mf) = self
                                    .impl_methods
                                    .get(&(tname.clone(), method.clone()))
                                    .cloned()
                                {
                                    for eff in &mf.uses {
                                        if !f.uses.contains(eff)
                                            && !self.handled_effects.contains(eff)
                                        {
                                            self.error(
                                                "UNDECLARED_EFFECT",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "calling '{}.{}' requires effect '{}'",
                                                    tname, method, eff
                                                ),
                                                vec![],
                                            );
                                        }
                                    }
                                    let expected_params =
                                        if mf.params.first().is_some_and(|p| p.name == "self") {
                                            &mf.params[1..]
                                        } else {
                                            &mf.params[..]
                                        };
                                    if args.len() != expected_params.len() {
                                        self.error(
                                            "ARG_COUNT_MISMATCH",
                                            &f.name,
                                            *span,
                                            format!(
                                                "method '{}.{}' expects {} arguments, got {}",
                                                tname,
                                                method,
                                                expected_params.len(),
                                                args.len()
                                            ),
                                            vec![],
                                        );
                                    }
                                    for (arg, param) in args.iter().zip(expected_params.iter()) {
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
                                                    "argument '{}' expects {}, found {}",
                                                    param.name,
                                                    param.ty.display(),
                                                    aty.display()
                                                ),
                                                vec![],
                                            );
                                        }
                                    }
                                    return mf.ret_ty.clone();
                                }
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
            } => {
                let sty = self.check_expr(scrutinee, f, active_tier, env, None, in_contract);
                let mut arm_ty = None;
                let mut covered_variants: BTreeSet<String> = BTreeSet::new();
                let mut has_wildcard = false;
                for arm in arms {
                    let mut arm_env = env.clone();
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
                            arm_env.insert(
                                bname.clone(),
                                VarInfo {
                                    ty: sty.clone(),
                                    mutable: false,
                                    linear: false,
                                    owned: true,
                                    moved: false,
                                    moved_line: None,
                                },
                            );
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
                                arm_env.insert(
                                    bname.clone(),
                                    VarInfo {
                                        ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                                        mutable: false,
                                        linear: false,
                                        owned: true,
                                        moved: false,
                                        moved_line: None,
                                    },
                                );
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
                    if arm_ty.is_none() {
                        arm_ty = Some(t);
                    }
                }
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
                                        *span,
                                        format!(
                                            "non-exhaustive match on enum '{}': missing variants [{}]",
                                            ename,
                                            missing.join(", ")
                                        ),
                                        vec!["add arms for all missing variants or a `_ => ...` wildcard".into()],
                                    );
                                }
                            }
                        }
                    }
                }
                arm_ty.unwrap_or(TypeExpr::Unit)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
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
                let mut then_env = env.clone();
                let mut else_env = env.clone();
                let t1 = self.check_block(then_blk, f, active_tier, &mut then_env, expected);
                self.check_block(else_blk, f, active_tier, &mut else_env, expected);
                self.check_branch_moves(then_blk, f, env, &then_env);
                self.check_branch_moves(else_blk, f, env, &else_env);
                t1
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
                                arm_env.insert(
                                    pname.clone(),
                                    VarInfo {
                                        ty: op_param.ty.clone(),
                                        mutable: false,
                                        linear: false,
                                        owned: true,
                                        moved: false,
                                        moved_line: None,
                                    },
                                );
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
                    cenv.insert(
                        p.clone(),
                        VarInfo {
                            ty: TypeExpr::U64,
                            mutable: false,
                            linear: false,
                            owned: true,
                            moved: false,
                            moved_line: None,
                        },
                    );
                }
                let ret_ty = self.check_expr(body, f, active_tier, &mut cenv, None, in_contract);
                TypeExpr::Named(format!("__Closure<{}|{}>", params.len(), ret_ty.display()))
            }
            Expr::Comptime { expr: inner, .. } => {
                let pure_fn = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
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
