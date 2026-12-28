use super::*;

// ============================================================================
// COST-DRIVEN CROSS-FUNCTION INLINING (FEEDS SSA SCCP / GVN / LICM / DCE!)
// ============================================================================

pub(super) fn inline_small_pure_fns(m: &mut Module) -> usize {
    let mut candidates: BTreeMap<String, FnDef> = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if is_inline_candidate(f) {
                candidates.insert(f.name.clone(), f.clone());
            }
        }
    }
    if candidates.is_empty() {
        return 0;
    }

    let mut total_inlined = 0usize;
    let mut counter = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() || f.tier == Tier::Gpu {
                continue;
            }
            let fname = f.name.clone();
            inline_calls_in_block(
                &mut f.body,
                &fname,
                &candidates,
                &mut counter,
                &mut total_inlined,
            );
        }
    }
    total_inlined
}

fn is_inline_candidate(f: &FnDef) -> bool {
    if f.name == "main"
        || f.name.starts_with("__ax_")
        || !f.type_params.is_empty()
        || f.tier != Tier::Shared
        || f.memo
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.body.stmts.len() > 8
        || f.body.tail.is_none()
    {
        return false;
    }
    if !matches!(
        f.ret_ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
    ) {
        return false;
    }
    if f.params.iter().any(|p| {
        p.mode != ParamMode::Read
            || !matches!(
                p.ty,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
            )
    }) {
        return false;
    }
    // Must be straight-line `let`s + pure tail expression (no loops, no early returns, no self/nested calls)
    for s in &f.body.stmts {
        match s {
            Stmt::Let {
                mutable: false,
                value,
                ..
            } if is_pure_leaf_expr(value) => {}
            _ => return false,
        }
    }
    f.body.tail.as_deref().is_some_and(is_pure_leaf_expr)
}

fn is_pure_leaf_expr(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } => is_pure_leaf_expr(expr),
        Expr::Binary { lhs, rhs, .. } => is_pure_leaf_expr(lhs) && is_pure_leaf_expr(rhs),
        _ => false,
    }
}

fn subst_expr_vars(e: &Expr, map: &HashMap<String, Expr>) -> Expr {
    match e {
        Expr::Var(n, _) => map.get(n).cloned().unwrap_or_else(|| e.clone()),
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_expr_vars(expr, map)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr_vars(lhs, map)),
            rhs: Box::new(subst_expr_vars(rhs, map)),
            span: *span,
        },
        _ => e.clone(),
    }
}

fn inline_calls_in_block(
    blk: &mut Block,
    caller_name: &str,
    candidates: &BTreeMap<String, FnDef>,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                inline_calls_in_expr(
                    value,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
            }
            Stmt::Return { value: Some(v), .. } => {
                inline_calls_in_expr(
                    v,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                inline_calls_in_expr(
                    cond,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_block(then_blk, caller_name, candidates, counter, total_inlined);
                if let Some(eb) = else_blk {
                    inline_calls_in_block(eb, caller_name, candidates, counter, total_inlined);
                }
            }
            Stmt::While { cond, body, .. } => {
                inline_calls_in_block(body, caller_name, candidates, counter, total_inlined);
                let _ = cond;
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                inline_calls_in_expr(
                    start,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_expr(
                    end,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_block(body, caller_name, candidates, counter, total_inlined);
            }
            _ => {}
        }
        out.extend(hoist);
        out.push(stmt);
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        let mut hoist = Vec::new();
        inline_calls_in_expr(
            t,
            caller_name,
            candidates,
            &mut hoist,
            counter,
            total_inlined,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

fn inline_calls_in_expr(
    e: &mut Expr,
    caller_name: &str,
    candidates: &BTreeMap<String, FnDef>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } => {
            inline_calls_in_expr(expr, caller_name, candidates, hoist, counter, total_inlined);
        }
        Expr::Binary { lhs, rhs, .. } => {
            inline_calls_in_expr(lhs, caller_name, candidates, hoist, counter, total_inlined);
            inline_calls_in_expr(rhs, caller_name, candidates, hoist, counter, total_inlined);
        }
        Expr::Call { callee, args, span } => {
            for a in args.iter_mut() {
                inline_calls_in_expr(
                    &mut a.expr,
                    caller_name,
                    candidates,
                    hoist,
                    counter,
                    total_inlined,
                );
            }
            if callee == caller_name {
                return;
            }
            let Some(cand) = candidates.get(callee) else {
                return;
            };
            if cand.params.len() != args.len() {
                return;
            }
            let sp = *span;
            *counter += 1;
            let tag = *counter;
            let mut subst: HashMap<String, Expr> = HashMap::new();
            for (p, a) in cand.params.iter().zip(args.iter()) {
                match &a.expr {
                    Expr::IntLit(_, _)
                    | Expr::FloatLit(_, _)
                    | Expr::BoolLit(_, _)
                    | Expr::Var(_, _) => {
                        subst.insert(p.name.clone(), a.expr.clone());
                    }
                    _ => {
                        let pname = format!("__inl_p{}_{}", tag, p.name);
                        hoist.push(Stmt::Let {
                            mutable: false,
                            name: pname.clone(),
                            ty: Some(p.ty.clone()),
                            value: a.expr.clone(),
                            span: sp,
                        });
                        subst.insert(p.name.clone(), Expr::Var(pname, sp));
                    }
                }
            }
            for s in &cand.body.stmts {
                if let Stmt::Let {
                    name, ty, value, ..
                } = s
                {
                    let lname = format!("__inl_l{}_{}", tag, name);
                    let new_val = subst_expr_vars(value, &subst);
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: lname.clone(),
                        ty: ty.clone(),
                        value: new_val,
                        span: sp,
                    });
                    subst.insert(name.clone(), Expr::Var(lname, sp));
                }
            }
            if let Some(tail) = &cand.body.tail {
                *e = subst_expr_vars(tail, &subst);
                *total_inlined += 1;
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args.iter_mut() {
                inline_calls_in_expr(
                    &mut a.expr,
                    caller_name,
                    candidates,
                    hoist,
                    counter,
                    total_inlined,
                );
            }
        }
        _ => {}
    }
}
