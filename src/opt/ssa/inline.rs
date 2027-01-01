use super::*;

// ============================================================================
// COST-DRIVEN CROSS-FUNCTION INLINING (FEEDS SSA SCCP / GVN / LICM / DCE!)
// ============================================================================

const MAX_INLINE_STMTS: usize = 8;
const MAX_INLINE_NODES: usize = 48;
const MAX_ZERO_HOIST_NODES: usize = 24;

#[derive(Clone)]
struct InlineCandidate {
    params: Vec<(String, TypeExpr)>,
    ret_ty: TypeExpr,
    prefix_lets: Vec<(String, Option<TypeExpr>, Expr)>,
    tail: Expr,
    tail_has_ret_ty: bool,
    node_count: usize,
}

struct InlineContext {
    aliases: BTreeMap<String, TypeExpr>,
    /// The fields of the structs without type parameters.
    fields: BTreeMap<String, Vec<(String, TypeExpr)>>,
    /// The results of the functions without type parameters.
    returns: BTreeMap<String, TypeExpr>,
    candidates: BTreeMap<String, InlineCandidate>,
}

/// The variables in scope with a known type.
type VarTypes = BTreeMap<String, TypeExpr>;

#[derive(Clone)]
struct Caller {
    name: String,
    types: VarTypes,
}

impl Caller {
    fn declare(&mut self, var: &str, ty: Option<TypeExpr>) {
        match ty {
            Some(ty) => self.types.insert(var.to_string(), ty),
            None => self.types.remove(var),
        };
    }
}

/// The type of the result of integer arithmetic, and of the index between two bounds.
fn common_type(sides: [Option<TypeExpr>; 2]) -> Option<TypeExpr> {
    match sides {
        [Some(l), Some(r)] if l == r => Some(l),
        [Some(TypeExpr::I64), Some(TypeExpr::U64)] | [Some(TypeExpr::U64), Some(TypeExpr::I64)] => {
            Some(TypeExpr::I64)
        }
        _ => None,
    }
}

impl InlineContext {
    /// The type that the lowering gives to `e`, or `None` where this is not clear.
    fn type_of(&self, e: &Expr, vars: &VarTypes) -> Option<TypeExpr> {
        match e {
            Expr::IntLit(..) => Some(TypeExpr::U64),
            Expr::FloatLit(..) => Some(TypeExpr::F64),
            Expr::BoolLit(..) => Some(TypeExpr::Bool),
            Expr::Var(name, _) => vars.get(name).cloned(),
            Expr::Call { callee, .. } => self.returns.get(callee).cloned(),
            Expr::StructLit { name, .. } => {
                Some(resolve_type(&TypeExpr::Named(name.clone()), &self.aliases).clone())
            }
            Expr::FieldAccess { expr, field, .. } => {
                let TypeExpr::Named(name) = self.type_of(expr, vars)? else {
                    return None;
                };
                let (_, ty) = self.fields.get(&name)?.iter().find(|(f, _)| f == field)?;
                Some(resolve_type(ty, &self.aliases).clone())
            }
            Expr::Unary { op, expr, .. } => Some(match (op, self.type_of(expr, vars)?) {
                (UnaryOp::Not, _) => TypeExpr::Bool,
                (UnaryOp::Neg, TypeExpr::F64) => TypeExpr::F64,
                (UnaryOp::Neg, _) => TypeExpr::I64,
            }),
            Expr::Binary { op, lhs, rhs, .. } => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    Some(TypeExpr::Bool)
                }
                BinOp::And | BinOp::Or => Some(TypeExpr::Bool),
                _ => common_type([self.type_of(lhs, vars), self.type_of(rhs, vars)]),
            },
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let [then_ty, else_ty] = [then_blk, else_blk].map(|blk| {
                    let tail = blk.tail.as_deref().filter(|_| blk.stmts.is_empty())?;
                    self.type_of(tail, vars)
                });
                then_ty.filter(|ty| Some(ty) == else_ty.as_ref())
            }
            _ => None,
        }
    }
}

pub(super) fn inline_small_pure_fns(m: &mut Module) -> usize {
    use crate::verify::smt::index::{Node, walk_block};
    // Inlining only rewrites direct calls. Discover them before cloning candidate
    // bodies, and preserve module order when visiting their callers.
    let mut called = std::collections::HashSet::new();
    let mut callers = Vec::new();
    for (index, item) in m.items.iter().enumerate() {
        let Item::Fn(f) = item else { continue };
        if !f.type_params.is_empty() || f.tier == Tier::Gpu {
            continue;
        }
        let mut has_call = false;
        walk_block(&f.body, &mut |node| {
            if let Node::Expr(Expr::Call { callee, .. }) = node {
                called.insert(callee.as_str());
                has_call = true;
            }
        });
        if has_call {
            callers.push(index);
        }
    }
    if callers.is_empty() {
        return 0;
    }
    let ctx = build_inline_context(m, &called);
    if ctx.candidates.is_empty() {
        return 0;
    }

    let mut total_inlined = 0usize;
    for index in callers {
        if let Item::Fn(f) = &mut m.items[index] {
            // Numbered per function: an edit must not rename temporaries in other functions,
            // or their cached code would no longer match.
            let mut counter = 0usize;
            let typed = |p: &Param| (p.name.clone(), resolve_type(&p.ty, &ctx.aliases).clone());
            let caller = Caller {
                name: f.name.clone(),
                types: f.params.iter().map(typed).collect(),
            };
            inline_calls_in_block(&mut f.body, &caller, &ctx, &mut counter, &mut total_inlined);
        }
    }
    total_inlined
}

fn build_inline_context(m: &Module, called: &std::collections::HashSet<&str>) -> InlineContext {
    let mut aliases: BTreeMap<String, TypeExpr> = BTreeMap::new();
    let mut drop_structs: BTreeSet<String> = BTreeSet::new();
    let mut fields: BTreeMap<String, Vec<(String, TypeExpr)>> = BTreeMap::new();

    for item in &m.items {
        match item {
            Item::TypeAlias(ta) => {
                aliases.insert(ta.name.clone(), ta.base_ty.clone());
            }
            Item::Impl(imp) if imp.trait_name == "Drop" => {
                drop_structs.insert(imp.target_ty.clone());
            }
            Item::Struct(sd) if sd.type_params.is_empty() => {
                let typed = sd.fields.iter().map(|f| (f.name.clone(), f.ty.clone()));
                fields.insert(sd.name.clone(), typed.collect());
            }
            _ => {}
        }
    }

    // Fixed-point discovery of non-Drop value structs composed purely of scalars & plain structs.
    let mut plain_structs: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut changed = false;
        for (name, fields) in &fields {
            if drop_structs.contains(name) || plain_structs.contains(name) {
                continue;
            }
            let all_plain = fields.iter().all(|(_, fty)| {
                let r = resolve_type(fty, &aliases);
                is_scalar_ty(r) || matches!(r, TypeExpr::Named(sn) if plain_structs.contains(sn))
            });
            if all_plain {
                plain_structs.insert(name.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let result = |item: &Item| match item {
        Item::Fn(f) if f.type_params.is_empty() && called.contains(f.name.as_str()) => {
            Some((f.name.clone(), resolve_type(&f.ret_ty, &aliases).clone()))
        }
        _ => None,
    };
    let mut ctx = InlineContext {
        returns: m.items.iter().filter_map(result).collect(),
        aliases,
        fields,
        candidates: BTreeMap::new(),
    };
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !called.contains(f.name.as_str()) {
                continue;
            }
            if let Some(cand) = extract_inline_candidate(f, &ctx, &plain_structs) {
                ctx.candidates.insert(f.name.clone(), cand);
            }
        }
    }
    ctx
}

fn resolve_type<'a>(mut ty: &'a TypeExpr, aliases: &'a BTreeMap<String, TypeExpr>) -> &'a TypeExpr {
    for _ in 0..8 {
        if let TypeExpr::Named(name) = ty
            && let Some(target) = aliases.get(name)
        {
            ty = target;
            continue;
        }
        break;
    }
    ty
}

fn is_scalar_ty(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
    )
}

fn is_inlinable_value_ty(
    ty: &TypeExpr,
    aliases: &BTreeMap<String, TypeExpr>,
    plain_structs: &BTreeSet<String>,
) -> bool {
    let r = resolve_type(ty, aliases);
    is_scalar_ty(r) || matches!(r, TypeExpr::Named(s) if plain_structs.contains(s))
}

fn extract_inline_candidate(
    f: &FnDef,
    ctx: &InlineContext,
    plain_structs: &BTreeSet<String>,
) -> Option<InlineCandidate> {
    let aliases = &ctx.aliases;
    if f.name == "main"
        || f.name.starts_with("__ax_")
        || !f.type_params.is_empty()
        || f.tier != Tier::Shared
        || f.memo
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.body.stmts.len() > MAX_INLINE_STMTS
    {
        return None;
    }
    if !is_inlinable_value_ty(&f.ret_ty, aliases, plain_structs) {
        return None;
    }
    if f.params
        .iter()
        .any(|p| p.mode != ParamMode::Read || !is_inlinable_value_ty(&p.ty, aliases, plain_structs))
    {
        return None;
    }

    // Collect leading immutable `let` bindings, then fold any remaining small early-return
    // `if` / `if-else` / `return` statements + tail into a single pure leaf expression.
    let mut prefix_lets = Vec::new();
    let mut idx = 0usize;
    while idx < f.body.stmts.len() {
        match &f.body.stmts[idx] {
            Stmt::Let {
                mutable: false,
                name,
                ty,
                value,
                ..
            } if is_pure_leaf_expr(value, plain_structs) => {
                prefix_lets.push((
                    name.clone(),
                    ty.as_ref().map(|t| resolve_type(t, aliases).clone()),
                    value.clone(),
                ));
                idx += 1;
            }
            _ => break,
        }
    }

    let tail =
        fold_branch_stmts_to_expr(&f.body.stmts[idx..], f.body.tail.as_deref(), plain_structs)?;
    let node_count = prefix_lets
        .iter()
        .map(|(_, _, v)| expr_node_count(v))
        .sum::<usize>()
        + expr_node_count(&tail);
    if node_count > MAX_INLINE_NODES {
        return None;
    }

    let params: Vec<_> = f
        .params
        .iter()
        .map(|p| (p.name.clone(), resolve_type(&p.ty, aliases).clone()))
        .collect();
    let ret_ty = resolve_type(&f.ret_ty, aliases).clone();
    let vars = params.iter().cloned().collect();
    Some(InlineCandidate {
        tail_has_ret_ty: ctx.type_of(&tail, &vars).as_ref() == Some(&ret_ty),
        params,
        ret_ty,
        prefix_lets,
        tail,
        node_count,
    })
}

fn extract_pure_return_block(blk: &Block, plain_structs: &BTreeSet<String>) -> Option<Expr> {
    if blk.stmts.is_empty() {
        let t = blk.tail.as_deref()?;
        return is_pure_leaf_expr(t, plain_structs).then(|| t.clone());
    }
    if blk.stmts.len() == 1
        && blk.tail.is_none()
        && let Stmt::Return { value: Some(v), .. } = &blk.stmts[0]
    {
        return is_pure_leaf_expr(v, plain_structs).then(|| v.clone());
    }
    None
}

fn fold_branch_stmts_to_expr(
    stmts: &[Stmt],
    tail: Option<&Expr>,
    plain_structs: &BTreeSet<String>,
) -> Option<Expr> {
    if stmts.is_empty() {
        let t = tail?;
        return is_pure_leaf_expr(t, plain_structs).then(|| t.clone());
    }
    match &stmts[0] {
        Stmt::Return { value: Some(v), .. } if stmts.len() == 1 && tail.is_none() => {
            is_pure_leaf_expr(v, plain_structs).then(|| v.clone())
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk: None,
            span,
        } if is_pure_leaf_expr(cond, plain_structs) => {
            // Early-return guard: `if cond { return e1; } <rest>` -> `if cond { e1 } else { <rest> }`
            if then_blk.stmts.len() != 1 || then_blk.tail.is_some() {
                return None;
            }
            let Stmt::Return {
                value: Some(ret_v), ..
            } = &then_blk.stmts[0]
            else {
                return None;
            };
            if !is_pure_leaf_expr(ret_v, plain_structs) {
                return None;
            }
            let else_v = fold_branch_stmts_to_expr(&stmts[1..], tail, plain_structs)?;
            Some(Expr::IfExpr {
                cond: Box::new(cond.clone()),
                then_blk: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(ret_v.clone())),
                    span: then_blk.span,
                },
                else_blk: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(else_v)),
                    span: *span,
                },
                span: *span,
            })
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk: Some(eb),
            span,
        } if stmts.len() == 1 && tail.is_none() && is_pure_leaf_expr(cond, plain_structs) => {
            let then_v = extract_pure_return_block(then_blk, plain_structs)?;
            let else_v = extract_pure_return_block(eb, plain_structs)?;
            Some(Expr::IfExpr {
                cond: Box::new(cond.clone()),
                then_blk: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(then_v)),
                    span: then_blk.span,
                },
                else_blk: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(else_v)),
                    span: eb.span,
                },
                span: *span,
            })
        }
        _ => None,
    }
}

fn is_pure_leaf_expr(e: &Expr, plain_structs: &BTreeSet<String>) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            is_pure_leaf_expr(expr, plain_structs)
        }
        Expr::Binary { lhs, rhs, .. } => {
            is_pure_leaf_expr(lhs, plain_structs) && is_pure_leaf_expr(rhs, plain_structs)
        }
        Expr::StructLit { name, fields, .. } => {
            plain_structs.contains(name)
                && fields
                    .iter()
                    .all(|(_, v)| is_pure_leaf_expr(v, plain_structs))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            is_pure_leaf_expr(cond, plain_structs)
                && then_blk.stmts.is_empty()
                && else_blk.stmts.is_empty()
                && then_blk
                    .tail
                    .as_deref()
                    .is_some_and(|t| is_pure_leaf_expr(t, plain_structs))
                && else_blk
                    .tail
                    .as_deref()
                    .is_some_and(|t| is_pure_leaf_expr(t, plain_structs))
        }
        _ => false,
    }
}

fn expr_node_count(e: &Expr) -> usize {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => 1,
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => 1 + expr_node_count(expr),
        Expr::Binary { lhs, rhs, .. } => 1 + expr_node_count(lhs) + expr_node_count(rhs),
        Expr::StructLit { fields, .. } => {
            1 + fields
                .iter()
                .map(|(_, v)| expr_node_count(v))
                .sum::<usize>()
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            1 + expr_node_count(cond)
                + then_blk.tail.as_deref().map_or(0, expr_node_count)
                + else_blk.tail.as_deref().map_or(0, expr_node_count)
        }
        _ => 1,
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
        Expr::FieldAccess { expr, field, span } => Expr::FieldAccess {
            expr: Box::new(subst_expr_vars(expr, map)),
            field: field.clone(),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr_vars(lhs, map)),
            rhs: Box::new(subst_expr_vars(rhs, map)),
            span: *span,
        },
        Expr::StructLit { name, fields, span } => Expr::StructLit {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.clone(), subst_expr_vars(v, map)))
                .collect(),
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

/// Returns true if `arg` can safely be substituted directly into an expression without
/// hoisting a `let` binding (used inside `while` conditions and short-circuit `&&`/`||` RHS).
fn can_subst_without_hoist(arg: &Expr) -> bool {
    match arg {
        Expr::Var(..) | Expr::BoolLit(..) | Expr::FloatLit(..) | Expr::IntLit(..) => true,
        Expr::FieldAccess { expr, .. } => matches!(expr.as_ref(), Expr::Var(_, _)),
        _ => false,
    }
}

fn inline_calls_in_block(
    blk: &mut Block,
    caller: &Caller,
    ctx: &InlineContext,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    let mut scope = caller.clone();
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let caller = &scope;
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                inline_calls_in_expr(value, caller, ctx, &mut hoist, true, counter, total_inlined);
            }
            Stmt::Return { value: Some(v), .. } => {
                inline_calls_in_expr(v, caller, ctx, &mut hoist, true, counter, total_inlined);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                inline_calls_in_expr(cond, caller, ctx, &mut hoist, true, counter, total_inlined);
                inline_calls_in_block(then_blk, caller, ctx, counter, total_inlined);
                if let Some(eb) = else_blk {
                    inline_calls_in_block(eb, caller, ctx, counter, total_inlined);
                }
            }
            Stmt::While { cond, body, .. } => {
                // Conditions re-evaluate every iteration: allow zero-hoist pure leaf inlining only.
                inline_calls_in_expr(cond, caller, ctx, &mut hoist, false, counter, total_inlined);
                inline_calls_in_block(body, caller, ctx, counter, total_inlined);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let mut in_body = caller.clone();
                let bounds = [&*start, &*end].map(|e| ctx.type_of(e, &caller.types));
                in_body.declare(var, common_type(bounds));
                inline_calls_in_expr(start, caller, ctx, &mut hoist, true, counter, total_inlined);
                if expr_is_pure_const(start) {
                    inline_calls_in_expr(
                        end,
                        caller,
                        ctx,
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
                        caller,
                        ctx,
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
                inline_calls_in_block(body, &in_body, ctx, counter, total_inlined);
            }
            _ => {}
        }
        hoist.push(stmt);
        for stmt in &hoist {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                let ty = match ty {
                    Some(ty) => Some(resolve_type(ty, &ctx.aliases).clone()),
                    None => ctx.type_of(value, &scope.types),
                };
                scope.declare(name, ty);
            }
        }
        out.extend(hoist);
    }
    let caller = &scope;
    if let Some(t) = blk.tail.as_deref_mut() {
        let mut hoist = Vec::new();
        inline_calls_in_expr(t, caller, ctx, &mut hoist, true, counter, total_inlined);
        out.extend(hoist);
    }
    blk.stmts = out;
}

/// True only if evaluating `e` cannot trap (no div/mod/overflow/bounds/index) and has no side effects.
fn expr_is_trap_and_effect_free(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::FieldAccess { expr, .. } => expr_is_trap_and_effect_free(expr),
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
                && !(matches!(op, BinOp::Shl | BinOp::Shr) && op.can_fault(rhs))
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
        Expr::Unary { op, expr, .. } => !op.can_fault(expr) && expr_cannot_mutate_or_effect(expr),
        Expr::FieldAccess { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. } => expr_cannot_mutate_or_effect(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            !matches!(op, BinOp::Div | BinOp::Mod)
                && !(matches!(op, BinOp::Shl | BinOp::Shr) && op.can_fault(rhs))
                && expr_cannot_mutate_or_effect(lhs)
                && expr_cannot_mutate_or_effect(rhs)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().all(|(_, v)| expr_cannot_mutate_or_effect(v))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_cannot_mutate_or_effect(cond)
                && stmts_cannot_mutate_or_effect(&then_blk.stmts)
                && stmts_cannot_mutate_or_effect(&else_blk.stmts)
                && then_blk
                    .tail
                    .as_deref()
                    .is_none_or(expr_cannot_mutate_or_effect)
                && else_blk
                    .tail
                    .as_deref()
                    .is_none_or(expr_cannot_mutate_or_effect)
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
    caller: &Caller,
    ctx: &InlineContext,
    hoist: &mut Vec<Stmt>,
    allow_hoist: bool,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            inline_calls_in_expr(
                expr,
                caller,
                ctx,
                hoist,
                allow_hoist,
                counter,
                total_inlined,
            );
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            inline_calls_in_expr(
                cond,
                caller,
                ctx,
                hoist,
                allow_hoist,
                counter,
                total_inlined,
            );
            inline_calls_in_block(then_blk, caller, ctx, counter, total_inlined);
            inline_calls_in_block(else_blk, caller, ctx, counter, total_inlined);
        }
        Expr::StructLit { fields, .. } => {
            let mut prefix_trap_free = allow_hoist;
            let mut prefix_pure_const = allow_hoist;
            for (_, v) in fields.iter_mut() {
                if prefix_pure_const {
                    inline_calls_in_expr(v, caller, ctx, hoist, true, counter, total_inlined);
                } else if prefix_trap_free {
                    let saved_v = v.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        v,
                        caller,
                        ctx,
                        &mut sub_hoist,
                        true,
                        counter,
                        total_inlined,
                    );
                    if stmts_cannot_mutate_or_effect(&sub_hoist) {
                        hoist.extend(sub_hoist);
                    } else {
                        *v = saved_v;
                        *counter = saved_counter;
                        *total_inlined = saved_inlined;
                    }
                } else {
                    inline_calls_in_expr(v, caller, ctx, hoist, false, counter, total_inlined);
                }
                if !expr_is_trap_and_effect_free(v) {
                    prefix_trap_free = false;
                }
                if !expr_is_pure_const(v) {
                    prefix_pure_const = false;
                }
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            inline_calls_in_expr(lhs, caller, ctx, hoist, allow_hoist, counter, total_inlined);
            // NEVER hoist anything out of short-circuit `&&` / `||` RHS, or past a trapping/effectful LHS.
            // If `lhs` reads any variable, only permit hoisting `rhs` when every hoisted statement
            // is provably mutation- and effect-free (prevents `n + dbl(bump(mut n))` reordering!).
            if allow_hoist
                && !matches!(op, BinOp::And | BinOp::Or)
                && expr_is_trap_and_effect_free(lhs)
            {
                if expr_is_pure_const(lhs) {
                    inline_calls_in_expr(rhs, caller, ctx, hoist, true, counter, total_inlined);
                } else {
                    let saved_rhs = rhs.clone();
                    let saved_counter = *counter;
                    let saved_inlined = *total_inlined;
                    let mut sub_hoist = Vec::new();
                    inline_calls_in_expr(
                        rhs,
                        caller,
                        ctx,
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
            } else {
                // Zero-hoist inlining stays strictly inside RHS (preserves short-circuit & eval order).
                inline_calls_in_expr(rhs, caller, ctx, hoist, false, counter, total_inlined);
            }
        }
        Expr::Call { callee, args, span } => {
            let mut prefix_trap_free = allow_hoist;
            let mut prefix_pure_const = allow_hoist;
            for a in args.iter_mut() {
                if prefix_pure_const {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller,
                        ctx,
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
                        caller,
                        ctx,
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
                } else {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller,
                        ctx,
                        hoist,
                        false,
                        counter,
                        total_inlined,
                    );
                }
                if a.mode != ParamMode::Read || !expr_is_trap_and_effect_free(&a.expr) {
                    prefix_trap_free = false;
                }
                if a.mode != ParamMode::Read || !expr_is_pure_const(&a.expr) {
                    prefix_pure_const = false;
                }
            }
            if *callee == caller.name {
                return;
            }
            let Some(cand) = ctx.candidates.get(callee) else {
                return;
            };
            if cand.params.len() != args.len() {
                return;
            }

            if !allow_hoist {
                // Zero-hoist pure substitution (e.g. inside `while` conditions or `&&`/`||` RHS).
                // Without a typed `let`, nothing converts an argument or the result.
                if !cand.prefix_lets.is_empty()
                    || cand.node_count > MAX_ZERO_HOIST_NODES
                    || !cand.tail_has_ret_ty
                    || !cand.params.iter().zip(args.iter()).all(|((_, pty), a)| {
                        a.mode == ParamMode::Read
                            && can_subst_without_hoist(&a.expr)
                            && ctx.type_of(&a.expr, &caller.types).as_ref() == Some(pty)
                    })
                {
                    return;
                }
                let mut subst: HashMap<String, Expr> = HashMap::new();
                for ((pname, _), a) in cand.params.iter().zip(args.drain(..)) {
                    subst.insert(pname.clone(), a.expr);
                }
                *e = subst_expr_vars(&cand.tail, &subst);
                *total_inlined += 1;
                return;
            }

            let sp = *span;
            *counter += 1;
            let tag = *counter;
            let mut subst: HashMap<String, Expr> = HashMap::new();
            // Always bind parameters through explicitly typed `let`s so declared signedness
            // (`i64` vs `u64` / `f64`) is preserved and each argument is evaluated once.
            for ((pname_orig, pty), a) in cand.params.iter().zip(args.drain(..)) {
                let pname = format!("__inl_p{}_{}", tag, pname_orig);
                hoist.push(Stmt::Let {
                    mutable: false,
                    name: pname.clone(),
                    ty: Some(pty.clone()),
                    value: a.expr,
                    span: sp,
                });
                subst.insert(pname_orig.clone(), Expr::Var(pname, sp));
            }
            for (name, ty, value) in &cand.prefix_lets {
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
            let rname = format!("__inl_r{}", tag);
            let new_tail = subst_expr_vars(&cand.tail, &subst);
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
        Expr::MethodCall { args, .. } => {
            let mut prefix_trap_free = allow_hoist;
            let mut prefix_pure_const = allow_hoist;
            for a in args.iter_mut() {
                if prefix_pure_const {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller,
                        ctx,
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
                        caller,
                        ctx,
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
                } else {
                    inline_calls_in_expr(
                        &mut a.expr,
                        caller,
                        ctx,
                        hoist,
                        false,
                        counter,
                        total_inlined,
                    );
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

#[test]
fn only_called_bodies_enter_the_inline_context() {
    let mut module = crate::parser::parse_module(
        "module m
    fn unused(x:u64) -> u64 { x +% 1 }
    fn bump(x:u64) -> u64 { x +% 2 }
    fn main() -> u64 { if true { return bump(4); } 3 }",
    )
    .unwrap();
    let ctx = build_inline_context(&module, &std::collections::HashSet::from(["bump"]));
    assert_eq!(ctx.candidates.len(), 1);
    assert_eq!(ctx.returns.len(), 1);
    let untouched = module.items[0].clone();
    assert_eq!(inline_small_pure_fns(&mut module), 1);
    assert_eq!(module.items[0], untouched);
}
