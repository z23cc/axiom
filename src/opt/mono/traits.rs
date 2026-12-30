use super::*;

// ============================================================================

pub(super) fn monomorphize_traits_and_impls(m: &mut Module, stats: &mut MonoStats) {
    let mut impl_methods: BTreeMap<(String, String), (String, Option<ParamMode>)> = BTreeMap::new(); // (target_ty, method) -> (mangled fn, self mode)
    let mut generated_fns: Vec<FnDef> = Vec::new();
    for item in &m.items {
        if let Item::Impl(im) = item {
            for mf in &im.methods {
                let mangled = format!("{}__{}", im.target_ty, mf.name);
                let self_mode = mf
                    .params
                    .first()
                    .filter(|p| p.name == "self")
                    .map(|p| p.mode);
                impl_methods.insert(
                    (im.target_ty.clone(), mf.name.clone()),
                    (mangled.clone(), self_mode),
                );
                let mut cloned = mf.clone();
                cloned.name = mangled;
                generated_fns.push(cloned);
                stats.trait_methods_monomorphized += 1;
            }
        }
    }
    if generated_fns.is_empty() {
        return;
    }
    let struct_fields: BTreeMap<String, BTreeMap<String, TypeExpr>> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Struct(sd) => Some((
                sd.name.clone(),
                sd.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect(),
            )),
            _ => None,
        })
        .collect();
    let mut fn_ret_types: BTreeMap<String, TypeExpr> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f.ret_ty.clone())),
            _ => None,
        })
        .collect();
    for gf in &generated_fns {
        fn_ret_types.insert(gf.name.clone(), gf.ret_ty.clone());
    }
    for item in &mut m.items {
        match item {
            Item::Fn(f) => {
                let mut var_tys = BTreeMap::new();
                for p in &f.params {
                    match &p.ty {
                        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => {
                            var_tys.insert(p.name.clone(), n.clone());
                        }
                        _ => {}
                    }
                }
                rewrite_trait_calls_block(
                    &mut f.body,
                    &mut var_tys,
                    &impl_methods,
                    &fn_ret_types,
                    &struct_fields,
                );
            }
            Item::Test(t) => {
                let mut var_tys = BTreeMap::new();
                rewrite_trait_calls_block(
                    &mut t.body,
                    &mut var_tys,
                    &impl_methods,
                    &fn_ret_types,
                    &struct_fields,
                );
            }
            _ => {}
        }
    }
    for mut gf in generated_fns {
        let mut var_tys = BTreeMap::new();
        for p in &gf.params {
            match &p.ty {
                TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => {
                    var_tys.insert(p.name.clone(), n.clone());
                }
                _ => {}
            }
        }
        rewrite_trait_calls_block(
            &mut gf.body,
            &mut var_tys,
            &impl_methods,
            &fn_ret_types,
            &struct_fields,
        );
        m.items.push(Item::Fn(gf));
    }
}

pub(super) fn unwrap_named_ty(ty: &TypeExpr) -> Option<String> {
    match ty {
        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
        TypeExpr::Tainted(inner) | TypeExpr::Secret(_, inner) => unwrap_named_ty(inner),
        _ => None,
    }
}

fn infer_named_ty(
    e: &Expr,
    var_tys: &BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, Option<ParamMode>)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) -> Option<String> {
    match e {
        Expr::Var(n, _) => var_tys.get(n).cloned(),
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::VariantLit { typestate, .. } => Some(typestate.clone()),
        Expr::FieldAccess { expr, field, .. } => {
            let base = infer_named_ty(expr, var_tys, impl_methods, fn_ret_types, struct_fields)?;
            struct_fields
                .get(&base)
                .and_then(|fs| fs.get(field))
                .and_then(unwrap_named_ty)
        }
        Expr::Call { callee, .. } => fn_ret_types.get(callee).and_then(unwrap_named_ty),
        Expr::MethodCall {
            receiver, method, ..
        } => {
            if matches!(method.as_str(), "new" | "with_capacity")
                && (receiver.starts_with("Channel<")
                    || receiver.starts_with("Map<")
                    || receiver.starts_with("Vec<")
                    || matches!(
                        receiver.as_str(),
                        "Vec" | "Map" | "StrMap" | "Channel" | "Tensor" | "StrBuf"
                    ))
            {
                return Some(receiver.clone());
            }
            if let Some(rty) = var_tys.get(receiver) {
                if method == "recv" {
                    if let Some(et) = crate::verify::check::parse_channel_elem_ty(rty) {
                        return unwrap_named_ty(&et);
                    }
                }
                if method == "get" {
                    if let Some((_, vt)) = crate::verify::check::parse_map_kv_tys(rty) {
                        return unwrap_named_ty(&vt);
                    }
                    if let Some(inner) = rty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>'))
                    {
                        return Some(inner.trim().to_string());
                    }
                }
                if let Some((mangled, _)) = impl_methods.get(&(rty.clone(), method.clone())) {
                    if let Some(rt) = fn_ret_types.get(mangled).and_then(unwrap_named_ty) {
                        return Some(rt);
                    }
                }
            }
            if let Some((mangled, None)) = impl_methods.get(&(receiver.clone(), method.clone())) {
                if let Some(rt) = fn_ret_types.get(mangled).and_then(unwrap_named_ty) {
                    return Some(rt);
                }
            }
            None
        }
        Expr::MethodCallExpr {
            receiver, method, ..
        } => {
            let rty = infer_named_ty(receiver, var_tys, impl_methods, fn_ret_types, struct_fields)?;
            if method == "recv" {
                if let Some(et) = crate::verify::check::parse_channel_elem_ty(&rty) {
                    return unwrap_named_ty(&et);
                }
            }
            if method == "get" {
                if let Some((_, vt)) = crate::verify::check::parse_map_kv_tys(&rty) {
                    return unwrap_named_ty(&vt);
                }
                if let Some(inner) = rty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                    return Some(inner.trim().to_string());
                }
            }
            if let Some((mangled, _)) = impl_methods.get(&(rty, method.clone())) {
                if let Some(rt) = fn_ret_types.get(mangled).and_then(unwrap_named_ty) {
                    return Some(rt);
                }
            }
            None
        }
        Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            infer_named_ty(expr, var_tys, impl_methods, fn_ret_types, struct_fields)
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            for blk in [then_blk, else_blk] {
                let mut local_tys = var_tys.clone();
                for st in &blk.stmts {
                    if let Stmt::Let {
                        name, ty, value, ..
                    } = st
                    {
                        if let Some(n) = ty.as_ref().and_then(unwrap_named_ty).or_else(|| {
                            infer_named_ty(
                                value,
                                &local_tys,
                                impl_methods,
                                fn_ret_types,
                                struct_fields,
                            )
                        }) {
                            local_tys.insert(name.clone(), n);
                        } else {
                            local_tys.remove(name);
                        }
                    }
                }
                if let Some(tail) = blk.tail.as_deref() {
                    if let Some(n) =
                        infer_named_ty(tail, &local_tys, impl_methods, fn_ret_types, struct_fields)
                    {
                        return Some(n);
                    }
                }
            }
            None
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                if let Some(n) = infer_named_ty(
                    &arm.body,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                ) {
                    return Some(n);
                }
            }
            None
        }
        _ => None,
    }
}

fn rewrite_trait_calls_block(
    blk: &mut Block,
    var_tys: &mut BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, Option<ParamMode>)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
                if let Some(n) = ty.as_ref().and_then(unwrap_named_ty).or_else(|| {
                    infer_named_ty(value, var_tys, impl_methods, fn_ret_types, struct_fields)
                }) {
                    var_tys.insert(name.clone(), n);
                } else {
                    var_tys.remove(name);
                }
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    rewrite_trait_calls_expr(
                        key,
                        var_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::ExprStmt { expr: value, .. } => {
                rewrite_trait_calls_expr(value, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                rewrite_trait_calls_expr(v, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_block(
                    then_blk,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
                if let Some(eb) = else_blk {
                    rewrite_trait_calls_block(
                        eb,
                        &mut var_tys.clone(),
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
            }
            Stmt::While { cond, body, .. } => {
                rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_block(
                    body,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                rewrite_trait_calls_expr(iter, var_tys, impl_methods, fn_ret_types, struct_fields);
                let mut inner = var_tys.clone();
                if let Some(ity) =
                    infer_named_ty(iter, var_tys, impl_methods, fn_ret_types, struct_fields)
                {
                    if let Some(elem) = ity.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        inner.insert(var.clone(), elem.trim().to_string());
                    } else {
                        inner.remove(var);
                    }
                } else {
                    inner.remove(var);
                }
                rewrite_trait_calls_block(
                    body,
                    &mut inner,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                rewrite_trait_calls_expr(start, var_tys, impl_methods, fn_ret_types, struct_fields);
                rewrite_trait_calls_expr(end, var_tys, impl_methods, fn_ret_types, struct_fields);
                let mut inner = var_tys.clone();
                inner.remove(var);
                rewrite_trait_calls_block(
                    body,
                    &mut inner,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                rewrite_trait_calls_block(
                    body,
                    &mut var_tys.clone(),
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        rewrite_trait_calls_expr(t, var_tys, impl_methods, fn_ret_types, struct_fields);
    }
}

fn rewrite_trait_calls_expr(
    expr: &mut Expr,
    var_tys: &BTreeMap<String, String>,
    impl_methods: &BTreeMap<(String, String), (String, Option<ParamMode>)>,
    fn_ret_types: &BTreeMap<String, TypeExpr>,
    struct_fields: &BTreeMap<String, BTreeMap<String, TypeExpr>>,
) {
    match expr {
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } => {
            for a in args.iter_mut() {
                rewrite_trait_calls_expr(
                    &mut a.expr,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            if let Some(tname) = var_tys.get(receiver) {
                if let Some((mangled, self_mode)) =
                    impl_methods.get(&(tname.clone(), method.clone()))
                {
                    let s = *span;
                    let mut new_args =
                        Vec::with_capacity(args.len() + usize::from(self_mode.is_some()));
                    if let Some(mode) = *self_mode {
                        new_args.push(CallArg {
                            mode,
                            expr: Expr::Var(receiver.clone(), s),
                            span: s,
                        });
                    }
                    new_args.extend(args.clone());
                    *expr = Expr::Call {
                        callee: mangled.clone(),
                        args: new_args,
                        span: s,
                    };
                    return;
                }
            }
            if let Some((mangled, None)) = impl_methods.get(&(receiver.clone(), method.clone())) {
                let s = *span;
                *expr = Expr::Call {
                    callee: mangled.clone(),
                    args: args.clone(),
                    span: s,
                };
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } => {
            rewrite_trait_calls_expr(receiver, var_tys, impl_methods, fn_ret_types, struct_fields);
            for a in args.iter_mut() {
                rewrite_trait_calls_expr(
                    &mut a.expr,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
            if let Some(tname) =
                infer_named_ty(receiver, var_tys, impl_methods, fn_ret_types, struct_fields)
            {
                if let Some((mangled, self_mode)) = impl_methods.get(&(tname, method.clone())) {
                    let s = *span;
                    let mut new_args =
                        Vec::with_capacity(args.len() + usize::from(self_mode.is_some()));
                    if let Some(mode) = *self_mode {
                        new_args.push(CallArg {
                            mode,
                            expr: (**receiver).clone(),
                            span: s,
                        });
                    }
                    new_args.extend(args.clone());
                    *expr = Expr::Call {
                        callee: mangled.clone(),
                        args: new_args,
                        span: s,
                    };
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_trait_calls_expr(lhs, var_tys, impl_methods, fn_ret_types, struct_fields);
            rewrite_trait_calls_expr(rhs, var_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::TableIndex { key: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => {
            rewrite_trait_calls_expr(inner, var_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::Call { args, .. } => {
            for a in args {
                rewrite_trait_calls_expr(
                    &mut a.expr,
                    var_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                rewrite_trait_calls_expr(v, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                rewrite_trait_calls_expr(el, var_tys, impl_methods, fn_ret_types, struct_fields);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    rewrite_trait_calls_expr(
                        ex,
                        var_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            rewrite_trait_calls_expr(cond, var_tys, impl_methods, fn_ret_types, struct_fields);
            rewrite_trait_calls_block(
                then_blk,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            rewrite_trait_calls_block(
                else_blk,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            rewrite_trait_calls_expr(
                scrutinee,
                var_tys,
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            let sty = infer_named_ty(
                scrutinee,
                var_tys,
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
            for arm in arms {
                let mut arm_tys = var_tys.clone();
                fn bind_pat_tys(
                    pat: &Pattern,
                    sty: Option<&String>,
                    arm_tys: &mut BTreeMap<String, String>,
                ) {
                    match pat {
                        Pattern::Bind(b) => {
                            if let Some(s) = sty {
                                arm_tys.insert(b.clone(), s.clone());
                            } else {
                                arm_tys.remove(b);
                            }
                        }
                        Pattern::Variant {
                            typestate,
                            bind: Some(b),
                            ..
                        } => {
                            arm_tys.insert(b.clone(), typestate.clone());
                        }
                        Pattern::Tuple(ps) => {
                            for p in ps {
                                bind_pat_tys(p, None, arm_tys);
                            }
                        }
                        Pattern::Or(ps) => {
                            for p in ps {
                                bind_pat_tys(p, sty, arm_tys);
                            }
                        }
                        _ => {}
                    }
                }
                bind_pat_tys(&arm.pattern, sty.as_ref(), &mut arm_tys);
                if let Some(g) = &mut arm.guard {
                    rewrite_trait_calls_expr(
                        g,
                        &arm_tys,
                        impl_methods,
                        fn_ret_types,
                        struct_fields,
                    );
                }
                rewrite_trait_calls_expr(
                    &mut arm.body,
                    &arm_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::Handle { body, arms, .. } => {
            rewrite_trait_calls_expr(body, var_tys, impl_methods, fn_ret_types, struct_fields);
            for arm in arms {
                let mut arm_tys = var_tys.clone();
                for p in &arm.params {
                    arm_tys.remove(p);
                }
                rewrite_trait_calls_expr(
                    &mut arm.body,
                    &arm_tys,
                    impl_methods,
                    fn_ret_types,
                    struct_fields,
                );
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut c_tys = var_tys.clone();
            for p in params {
                c_tys.remove(p);
            }
            rewrite_trait_calls_expr(body, &c_tys, impl_methods, fn_ret_types, struct_fields);
        }
        Expr::TierRpc { body, .. } => {
            rewrite_trait_calls_block(
                body,
                &mut var_tys.clone(),
                impl_methods,
                fn_ret_types,
                struct_fields,
            );
        }
        _ => {}
    }
}

// ============================================================================
// PART 4: COMPILE-TIME PURE EVALUATION (`comptime(expr)` -> `0 ns` CONSTANT!)
// ============================================================================
