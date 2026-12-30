use super::*;

mod calls;
mod methods;
use super::maps::KeyUse;
use crate::verify::expr_ty::{container_elem_ty, container_method_ty, vec_elem_ty};

impl Checker<'_> {
    pub(super) fn container_method_ty(
        &mut self,
        container: &str,
        method: &str,
        sym: &str,
        span: Span,
    ) -> TypeExpr {
        container_method_ty(container, method)
            .unwrap_or_else(|| self.unknown_method(container, method, sym, span))
    }

    pub(super) fn unknown_method(
        &mut self,
        owner: &str,
        method: &str,
        sym: &str,
        span: Span,
    ) -> TypeExpr {
        let checked = method.strip_suffix("_unchecked");
        let advice = match checked.filter(|name| container_method_ty(owner, name).is_some()) {
            Some(checked) => vec![format!(
                "use `{checked}`; the compiler leaves out its check where it is proved"
            )],
            None => builtins::suggest(owner, method, false),
        };
        let message = format!("{owner} has no method '{method}'");
        self.error("UNKNOWN_METHOD", sym, span, message, advice);
        TypeExpr::Unit
    }

    pub(super) fn check_expr_or_pipeline(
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
                let changes = self.changes.len();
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
                        if !self.has_order(&lty, &rty) {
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
                    BinOp::Eq | BinOp::Ne => {
                        self.check_equality((lhs, &lty), (rhs, &rty), changes, f, env, *span);
                        TypeExpr::Bool
                    }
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
                    let index = (key.as_ref(), KeyUse::LookedUp);
                    self.check_index(index, Some(&vinfo.ty), f, active_tier, env, in_contract);
                    container_elem_ty(&vinfo.ty).unwrap_or_else(|| {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            *span,
                            format!("cannot index value of type {}", vinfo.ty.display()),
                            vec![],
                        );
                        TypeExpr::U64
                    })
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
                                            if !self.is_owned(&info) {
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
                                if self.is_owned_heap_handle_ty(&fd.ty)
                                    || self.type_needs_drop(&fd.ty)
                                {
                                    let peeled = Self::peel_transparent_expr(fexpr);
                                    match peeled {
                                        Expr::Var(vn, vspan) => {
                                            if let Some(info) = env.get(vn).cloned() {
                                                if !self.is_owned(&info) {
                                                    self.error(
                                                        "MVS_MOVE_FROM_BORROW",
                                                        &f.name,
                                                        *vspan,
                                                        format!(
                                                            "cannot move borrowed handle '{}' ({}) into variant '{}.{}.{}'",
                                                            vn,
                                                            info.ty.display(),
                                                            typestate,
                                                            variant,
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
                                                    "cannot move owned field out of struct into '{}.{}.{}'",
                                                    typestate, variant, fname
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
                                                    "cannot move borrowed container element ({}) into variant '{}.{}.{}'",
                                                    fd.ty.display(),
                                                    typestate,
                                                    variant,
                                                    fname
                                                ),
                                                vec![],
                                            );
                                        }
                                        _ => {}
                                    }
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
                    let [lhs, rhs] = [&args[0].expr, &args[1].expr];
                    let lty = self.check_expr(lhs, f, active_tier, env, None, in_contract);
                    let changes = self.changes.len();
                    let rty = self.check_expr(rhs, f, active_tier, env, Some(&lty), in_contract);
                    self.check_equality((lhs, &lty), (rhs, &rty), changes, f, env, *span);
                    return TypeExpr::Unit;
                }

                if let Some(target_fn) = self.fns.get(callee).copied() {
                    self.check_callable_invocation(
                        callee,
                        target_fn,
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
                    if let Some((fparams, fret)) = cinfo.ty.fn_signature() {
                        if let TypeExpr::Fn { uses, .. } = &cinfo.ty {
                            self.call_signature(callee, uses, f, *span);
                        }
                        if args.len() != fparams.len() {
                            self.error(
                                "ARG_COUNT_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "function parameter '{}' expects {} argument(s), got {}",
                                    callee,
                                    fparams.len(),
                                    args.len()
                                ),
                                vec![],
                            );
                        }
                        for (a, pty) in args.iter().zip(fparams.iter()) {
                            let aty = self.check_expr(
                                &a.expr,
                                f,
                                active_tier,
                                env,
                                Some(pty),
                                in_contract,
                            );
                            if !self.type_assignable(&aty, pty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "argument to '{}' expects {}, found {}",
                                        callee,
                                        pty.display(),
                                        aty.display()
                                    ),
                                    vec![],
                                );
                            }
                        }
                        return fret;
                    }
                    if let TypeExpr::Named(ref cname) = cinfo.ty {
                        if let Some(inner) = cname
                            .strip_prefix("__Closure<")
                            .and_then(|s| s.strip_suffix('>'))
                        {
                            if let Some((arity_s, ret_s)) = inner.split_once(',') {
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
                                self.refuse_moved_closure(cinfo.binding_id, f, *span);
                                self.call_closure(callee, cinfo.binding_id, f, active_tier, *span);
                                return match TypeExpr::parse(ret_s) {
                                    TypeExpr::Named(_) => TypeExpr::U64,
                                    ty => ty,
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
            } => self.check_method_call(
                receiver,
                method,
                args,
                *span,
                f,
                active_tier,
                env,
                expected,
                in_contract,
            ),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                span,
            } => self.check_method_call_expr(
                receiver,
                method,
                args,
                *span,
                f,
                active_tier,
                env,
                expected,
                in_contract,
            ),
            Expr::Declassify { expr: inner, .. } => self
                .check_expr(inner, f, active_tier, env, None, in_contract)
                .declassified(),
            Expr::Sanitize { expr: inner, .. } => self
                .check_expr(inner, f, active_tier, env, None, in_contract)
                .sanitized(),
            Expr::TierRpc { tier, body, span } => {
                if *tier == Tier::Server {
                    self.require_effect("Net", f, *span);
                } else {
                    self.contract_effect("calls another tier", f, *span);
                }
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
                let base = self.moves.clone();
                let mut then_env = env.clone();
                self.refine_match_bounds(&mut then_env, cond, true);
                let t1 = self.check_block(then_blk, f, active_tier, &mut then_env, expected);
                if let Some(ref tail) = then_blk.tail {
                    if self.is_owned_heap_handle_ty(&t1) {
                        match Self::peel_transparent_expr(tail) {
                            Expr::Var(vn, vspan) => {
                                if let Some(vinfo) = then_env.get(vn).cloned() {
                                    if !self.is_owned(&vinfo) {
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
                let then_moves = std::mem::replace(&mut self.moves, base.clone());

                let mut else_env = env.clone();
                self.refine_match_bounds(&mut else_env, cond, false);
                let t2 = self.check_block(else_blk, f, active_tier, &mut else_env, expected);
                if let Some(ref tail) = else_blk.tail {
                    if self.is_owned_heap_handle_ty(&t2) {
                        match Self::peel_transparent_expr(tail) {
                            Expr::Var(vn, vspan) => {
                                if let Some(vinfo) = else_env.get(vn).cloned() {
                                    if !self.is_owned(&vinfo) {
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
                let else_moves = std::mem::take(&mut self.moves);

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
                let paths = [
                    (!block_always_leaves(then_blk)).then_some(then_moves),
                    (!block_always_leaves(else_blk)).then_some(else_moves),
                ];
                self.moves = Moves::after_paths(paths.into_iter().flatten()).unwrap_or(base);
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
                                let owned = !self.is_owned_heap_handle_ty(&op_param.ty);
                                let vi = self.new_var(op_param.ty.clone(), false, false, owned);
                                self.bind(&mut arm_env, pname, vi, f, arm.span);
                            }
                            let aty = self.check_expr(
                                &arm.body,
                                f,
                                active_tier,
                                &mut arm_env,
                                Some(&op.ret_ty),
                                in_contract,
                            );
                            if self.is_owned_heap_handle_ty(&op.ret_ty)
                                && self.expr_may_borrow_handle(&arm.body, &arm_env)
                            {
                                self.error(
                                    "MVS_BORROW_ESCAPE_RETURN",
                                    &f.name,
                                    arm.body.span(),
                                    format!(
                                        "handler arm '{}.{}' cannot return a value that it only borrows ({})",
                                        effect,
                                        arm.op_name,
                                        op.ret_ty.display()
                                    ),
                                    vec!["make a new value for the result".into()],
                                );
                            }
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
            Expr::Closure { params, body, span } => {
                let has_name = self.named_closure.take() == Some(*span);
                let mut cenv = self.captured_env(env);
                for p in params {
                    let id = self.new_var(TypeExpr::U64, false, false, false).binding_id;
                    self.bind(&mut cenv, p, Self::closure_param(id), f, *span);
                }
                let (ret_ty, facts) =
                    self.check_closure_body(body, f, active_tier, cenv, None, in_contract);
                if has_name {
                    self.closure_facts.insert((span.line, span.col), facts);
                } else {
                    // Nothing tells later which closure runs.
                    let handled = std::mem::take(&mut self.handled_effects);
                    self.run_closure("closure", &facts, f, *span);
                    self.handled_effects = handled;
                }
                TypeExpr::Named(format!("__Closure<{},{}>", params.len(), ret_ty.display()))
            }
            Expr::Comptime { expr: inner, .. } => {
                let pure_fn = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    fast_math: false,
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
                let outer = self.closure.take();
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
                self.closure = outer;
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
            Expr::Try { expr: inner, span } => {
                // One part of the value goes to the caller, the other is the value of `e`.
                self.keep(inner);
                let inner_ty = self.check_expr(inner, f, active_tier, env, None, in_contract);
                let Some(kind) = self.classify_try_ty(&inner_ty) else {
                    // Legacy `fails { ... }` transparent propagation (e.g. `checked_div(a, b)?`)
                    return inner_ty;
                };
                let ret_kind = self.classify_try_ty(&f.ret_ty);
                match kind {
                    crate::verify::expr_ty::TryKind::Option { ok_ty, .. } => {
                        if !matches!(
                            ret_kind,
                            Some(crate::verify::expr_ty::TryKind::Option { .. })
                        ) {
                            self.error(
                                "TRY_RETURN_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "the `?` operator on `{}` can only be used in a function returning `Option<...>`, found return type `{}`",
                                    inner_ty.display(),
                                    f.ret_ty.display()
                                ),
                                vec!["change the enclosing function's return type to `Option<...>` or handle with `match`".into()],
                            );
                        }
                        if self.is_owned_heap_handle_ty(&ok_ty) {
                            match Self::peel_transparent_expr(inner) {
                                Expr::Var(vn, vspan) => {
                                    if let Some(info) = env.get(vn).cloned() {
                                        if !self.is_owned(&info) {
                                            self.error(
                                                "MVS_MOVE_FROM_BORROW",
                                                &f.name,
                                                *vspan,
                                                format!(
                                                    "cannot move owned payload ({}) out of borrowed '{}' via `?`; transfer ownership with `take`",
                                                    ok_ty.display(),
                                                    vn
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
                                        *span,
                                        format!(
                                            "cannot move owned handle ({}) out of struct field via `?`",
                                            ok_ty.display()
                                        ),
                                        vec![],
                                    );
                                }
                                _ if self.expr_may_borrow_handle(inner, env) => {
                                    self.error(
                                        "MVS_MOVE_FROM_BORROW",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot move owned payload ({}) out of borrowed container element via `?`",
                                            ok_ty.display()
                                        ),
                                        vec![],
                                    );
                                }
                                _ => {}
                            }
                        }
                        ok_ty
                    }
                    crate::verify::expr_ty::TryKind::Result { ok_ty, err_ty, .. } => {
                        match ret_kind {
                            Some(crate::verify::expr_ty::TryKind::Result {
                                err_ty: ret_err_ty,
                                ..
                            }) => {
                                if !self.type_assignable(&err_ty, &ret_err_ty) {
                                    self.error(
                                        "TRY_RETURN_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "the `?` operator cannot propagate error type `{}` into function return error type `{}`",
                                            err_ty.display(),
                                            ret_err_ty.display()
                                        ),
                                        vec![format!(
                                            "align error types (`{}` vs `{}`) or map the error with `match`",
                                            err_ty.display(),
                                            ret_err_ty.display()
                                        )],
                                    );
                                }
                            }
                            _ => {
                                self.error(
                                    "TRY_RETURN_MISMATCH",
                                    &f.name,
                                    *span,
                                    format!(
                                        "the `?` operator on `{}` can only be used in a function returning `Result<..., E>`, found return type `{}`",
                                        inner_ty.display(),
                                        f.ret_ty.display()
                                    ),
                                    vec!["change the enclosing function's return type to `Result<..., E>` or handle with `match`".into()],
                                );
                            }
                        }
                        if self.is_owned_heap_handle_ty(&ok_ty)
                            || self.is_owned_heap_handle_ty(&err_ty)
                        {
                            match Self::peel_transparent_expr(inner) {
                                Expr::Var(vn, vspan) => {
                                    if let Some(info) = env.get(vn).cloned() {
                                        if !self.is_owned(&info) {
                                            self.error(
                                                "MVS_MOVE_FROM_BORROW",
                                                &f.name,
                                                *vspan,
                                                format!(
                                                    "cannot move owned payload out of borrowed '{}' via `?`; transfer ownership with `take`",
                                                    vn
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
                                        *span,
                                        "cannot move owned handle out of struct field via `?`"
                                            .into(),
                                        vec![],
                                    );
                                }
                                _ if self.expr_may_borrow_handle(inner, env) => {
                                    self.error(
                                        "MVS_MOVE_FROM_BORROW",
                                        &f.name,
                                        *span,
                                        "cannot move owned payload out of borrowed container element via `?`".into(),
                                        vec![],
                                    );
                                }
                                _ => {}
                            }
                        }
                        ok_ty
                    }
                }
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
                    self.keep_value(el, &t, f, env, in_contract);
                    if elem_ty.is_none() {
                        elem_ty = Some(t);
                    }
                }
                let elem_ty = elem_ty.map(|ty| match self.resolve_alias(&ty) {
                    scalar @ (TypeExpr::F64 | TypeExpr::Str) => scalar.clone(),
                    _ => ty,
                });
                // `[1.5]` is also a `Vec<Price>` for `type Price = f64`.
                if let (Some(ty), Some(TypeExpr::Named(vec))) = (&elem_ty, expected) {
                    if vec_elem_ty(vec).is_some_and(|elem| self.resolve_alias(&elem) == ty) {
                        return TypeExpr::Named(vec.clone());
                    }
                }
                match elem_ty {
                    Some(TypeExpr::F64) => {
                        if matches!(expected, Some(TypeExpr::Named(n)) if n == "Vec<f32>") {
                            return TypeExpr::Named("Vec<f32>".into());
                        }
                        TypeExpr::Named("Vec<f64>".into())
                    }
                    Some(TypeExpr::Str) => TypeExpr::Named("Vec<str>".into()),
                    Some(TypeExpr::Named(ref s)) if self.structs.contains_key(s) => {
                        TypeExpr::Named(format!("Vec<{}>", s))
                    }
                    Some(TypeExpr::Named(ref s) | TypeExpr::Typestate(ref s, _))
                        if self.typestates.get(s).is_some_and(|ts| !ts.is_linear) =>
                    {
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
