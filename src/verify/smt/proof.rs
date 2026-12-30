//! Explicit proof requests. Keep relational queries and portable verification
//! conditions out of the ordinary compiler and its proof cache.
use super::*;

pub(crate) struct Query {
    pub clause: String,
    pub problem: String,
}

fn scalar(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool)
}

// Restrict the pilot to first-order, loop-free programs. No calls with
// unverified contracts, hidden state, nondeterminism or I/O.
fn expression(e: &Expr) -> bool {
    match e {
        Expr::Var(..) | Expr::IntLit(..) | Expr::BoolLit(..) => true,
        Expr::Declassify { expr, .. } | Expr::Unary { expr, .. } => expression(expr),
        Expr::Binary { lhs, rhs, .. } => expression(lhs) && expression(rhs),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => expression(cond) && block(then_blk) && block(else_blk),
        _ => false,
    }
}

fn block(b: &Block) -> bool {
    b.stmts.iter().all(|stmt| match stmt {
        Stmt::Let { ty, value, .. } => ty.as_ref().is_none_or(scalar) && expression(value),
        Stmt::Return {
            value: Some(value), ..
        } => expression(value),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => expression(cond) && block(then_blk) && else_blk.as_ref().is_none_or(block),
        _ => false,
    }) && b.tail.as_deref().is_none_or(expression)
}

/// Compare implementations. Neither run may assume the function's own
/// ensures. Share public inputs, duplicate each secret independently.
fn product(f: &FnDef) -> Result<(FnDef, FnDef), String> {
    if !f.requires.is_empty() {
        return Err("noninterference currently requires an unrestricted input domain".into());
    }
    let mut body = f.clone();
    body.name = "$implementation".into();
    body.ensures.clear();
    body.ensures_bind = None;
    let mut probe = body.clone();
    probe.name = "$public_result".into();
    let span = f.span;
    let mut args = Vec::new();
    let mut other = Vec::new();
    for p in &f.params {
        let mut second = p.clone();
        if matches!(p.ty, TypeExpr::Secret(..)) {
            second.name = format!("$other_{}", p.name);
            probe.params.push(second.clone());
        }
        args.push(CallArg::read(Expr::Var(p.name.clone(), span)));
        other.push(CallArg::read(Expr::Var(second.name, span)));
    }
    if probe.params.len() == f.params.len() {
        return Err("noninterference needs at least one Secret parameter".into());
    }
    let call = |args| {
        Box::new(Expr::Call {
            callee: body.name.clone(),
            args,
            span,
        })
    };
    probe.ret_ty = TypeExpr::Bool;
    probe.body.stmts.clear();
    probe.body.tail = Some(Box::new(Expr::Binary {
        op: BinOp::Eq,
        lhs: call(args),
        rhs: call(other),
        span,
    }));
    probe.ensures_bind = Some("$same".into());
    probe.ensures = vec![Expr::Var("$same".into(), span)];
    Ok((body, probe))
}

pub(crate) fn run(
    m: &Module,
    name: &str,
    noninterference: bool,
    export: bool,
) -> Result<(FnVerification, Vec<Query>), String> {
    let f = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        })
        .ok_or_else(|| format!("unknown function '{name}'"))?;
    if !noninterference && f.ensures.is_empty() {
        return Err("expected a postcondition or --noninterference".into());
    }
    if !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.decreases.is_some()
        || !scalar(&f.ret_ty)
        || !f.params.iter().all(|p| {
            p.mode == ParamMode::Read
                && (scalar(&p.ty) || matches!(&p.ty, TypeExpr::Secret(_, inner) if scalar(inner)))
        })
        || !block(&f.body)
        || !f.requires.iter().chain(&f.ensures).all(expression)
    {
        return Err(
            "unsupported proof target: expected a pure, loop-free scalar function without calls"
                .into(),
        );
    }
    // Do not import assumptions or state from other functions.
    let mut isolated = Module {
        name: m.name.clone(),
        imports: vec![],
        items: vec![],
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        pure_modules: m.pure_modules.clone(),
        visibility_violations: vec![],
    };
    let target = if noninterference {
        let (body, probe) = product(f)?;
        isolated.items.push(Item::Fn(body));
        probe
    } else {
        f.clone()
    };
    let defs = Definitions::new(&isolated);
    let mut queries = Vec::new();
    let result = verify_fn(&target, &defs, export.then_some(&mut queries));
    Ok((result, queries))
}
