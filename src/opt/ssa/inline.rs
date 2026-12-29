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
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() || f.tier == Tier::Gpu {
                continue;
            }
            // Numbered per function: an edit must not rename temporaries in other functions,
            // or their cached code would no longer match.
            let mut counter = 0usize;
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
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            is_pure_leaf_expr(cond)
                && then_blk.stmts.is_empty()
                && else_blk.stmts.is_empty()
                && then_blk.tail.as_deref().is_some_and(is_pure_leaf_expr)
                && else_blk.tail.as_deref().is_some_and(is_pure_leaf_expr)
        }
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
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            span,
        } => Expr::IfExpr {
            cond: Box::new(subst_expr_vars(cond, map)),
            then_blk: Block {
                stmts: Vec::new(),
                tail: then_blk
                    .tail
                    .as_deref()
                    .map(|t| Box::new(subst_expr_vars(t, map))),
                span: then_blk.span,
            },
            else_blk: Block {
                stmts: Vec::new(),
                tail: else_blk
                    .tail
                    .as_deref()
                    .map(|t| Box::new(subst_expr_vars(t, map))),
                span: else_blk.span,
            },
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
                    true,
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
                    true,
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
                    true,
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
                    true,
                    counter,
                    total_inlined,
                );
                if expr_is_pure_const(start) {
                    inline_calls_in_expr(
                        end,
                        caller_name,
                        candidates,
                        &mut hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                } else if expr_is_trap_and_effect_free(start) {
                    let saved_end = end.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        end,
                        caller_name,
                        candidates,
                        &mut sub_hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                    if stmts_cannot_mutate_or_effect(&sub_hoist) {
                        hoist.extend(sub_hoist);
                    } else {
                        *end = saved_end;
                        *counter = saved_counter;
                        *total_inlined = saved_inlined;
                    }
                }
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
            true,
            counter,
            total_inlined,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

/// True only if evaluating `e` cannot trap (no div/mod/overflow/bounds/index) and has no side effects.
fn expr_is_trap_and_effect_free(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary {
            op: UnaryOp::Not,
            expr,
            ..
        } => expr_is_trap_and_effect_free(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            matches!(
                op,
                BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::WrapAdd
                    | BinOp::WrapSub
                    | BinOp::WrapMul
            ) && expr_is_trap_and_effect_free(lhs)
                && expr_is_trap_and_effect_free(rhs)
        }
        _ => false,
    }
}

/// True only if `e` reads no variables, has no side effects, and cannot trap.
fn expr_is_pure_const(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_) => true,
        Expr::Unary {
            op: UnaryOp::Not,
            expr,
            ..
        } => expr_is_pure_const(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            !matches!(op, BinOp::Div | BinOp::Mod)
                && expr_is_pure_const(lhs)
                && expr_is_pure_const(rhs)
        }
        _ => false,
    }
}

/// True only if evaluating `e` cannot mutate any variable or perform any call/side effect.
fn expr_cannot_mutate_or_effect(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. } => expr_cannot_mutate_or_effect(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            !matches!(op, BinOp::Div | BinOp::Mod)
                && expr_cannot_mutate_or_effect(lhs)
                && expr_cannot_mutate_or_effect(rhs)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().all(|(_, v)| expr_cannot_mutate_or_effect(v))
        }
        _ => false,
    }
}

fn stmts_cannot_mutate_or_effect(stmts: &[Stmt]) -> bool {
    stmts.iter().all(|s| match s {
        Stmt::Let { value, .. } => expr_cannot_mutate_or_effect(value),
        _ => false,
    })
}

fn inline_calls_in_expr(
    e: &mut Expr,
    caller_name: &str,
    candidates: &BTreeMap<String, FnDef>,
    hoist: &mut Vec<Stmt>,
    allow_hoist: bool,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } => {
            inline_calls_in_expr(
                expr,
                caller_name,
                candidates,
                hoist,
                allow_hoist,
                counter,
                total_inlined,
            );
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            inline_calls_in_expr(
                lhs,
                caller_name,
                candidates,
                hoist,
                allow_hoist,
                counter,
                total_inlined,
            );
            // NEVER hoist anything out of short-circuit `&&` / `||` RHS, or past a trapping/effectful LHS.
            // If `lhs` reads any variable, only permit hoisting `rhs` when every hoisted statement
            // is provably mutation- and effect-free (prevents `n + dbl(bump(mut n))` reordering!).
            if allow_hoist
                && !matches!(op, BinOp::And | BinOp::Or)
                && expr_is_trap_and_effect_free(lhs)
            {
                if expr_is_pure_const(lhs) {
                    inline_calls_in_expr(
                        rhs,
                        caller_name,
                        candidates,
                        hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                } else {
                    let saved_rhs = rhs.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        rhs,
                        caller_name,
                        candidates,
                        &mut sub_hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                    if stmts_cannot_mutate_or_effect(&sub_hoist) {
                        hoist.extend(sub_hoist);
                    } else {
                        *rhs = saved_rhs;
                        *counter = saved_counter;
                        *total_inlined = saved_inlined;
                    }
                }
            }
        }
        Expr::Call { callee, args, span } => {
            let mut prefix_trap_free = allow_hoist;
            let mut prefix_pure_const = allow_hoist;
            for a in args.iter_mut() {
                if prefix_pure_const {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller_name,
                        candidates,
                        hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                } else if prefix_trap_free {
                    let saved_arg = a.expr.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller_name,
                        candidates,
                        &mut sub_hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                    if stmts_cannot_mutate_or_effect(&sub_hoist) {
                        hoist.extend(sub_hoist);
                    } else {
                        a.expr = saved_arg;
                        *counter = saved_counter;
                        *total_inlined = saved_inlined;
                    }
                }
                if a.mode != ParamMode::Read || !expr_is_trap_and_effect_free(&a.expr) {
                    prefix_trap_free = false;
                }
                if a.mode != ParamMode::Read || !expr_is_pure_const(&a.expr) {
                    prefix_pure_const = false;
                }
            }
            if !allow_hoist || callee == caller_name {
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
            // Always bind parameters through explicitly typed `let`s so declared signedness
            // (`i64` vs `u64` / `f64`) is preserved and each argument is evaluated once.
            for (p, a) in cand.params.iter().zip(args.iter()) {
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
                let rname = format!("__inl_r{}", tag);
                let new_tail = subst_expr_vars(tail, &subst);
                hoist.push(Stmt::Let {
                    mutable: false,
                    name: rname.clone(),
                    ty: Some(cand.ret_ty.clone()),
                    value: new_tail,
                    span: sp,
                });
                *e = Expr::Var(rname, sp);
                *total_inlined += 1;
            }
        }
        Expr::MethodCall { args, .. } => {
            let mut prefix_trap_free = allow_hoist;
            let mut prefix_pure_const = allow_hoist;
            for a in args.iter_mut() {
                if prefix_pure_const {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller_name,
                        candidates,
                        hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                } else if prefix_trap_free {
                    let saved_arg = a.expr.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller_name,
                        candidates,
                        &mut sub_hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                    if stmts_cannot_mutate_or_effect(&sub_hoist) {
                        hoist.extend(sub_hoist);
                    } else {
                        a.expr = saved_arg;
                        *counter = saved_counter;
                        *total_inlined = saved_inlined;
                    }
                }
                if a.mode != ParamMode::Read || !expr_is_trap_and_effect_free(&a.expr) {
                    prefix_trap_free = false;
                }
                if a.mode != ParamMode::Read || !expr_is_pure_const(&a.expr) {
                    prefix_pure_const = false;
                }
            }
        }
        _ => {}
    }
}
