//! A discarded pivot becomes the neighbour of the remaining half-open interval.
//! These local facts need no assumption about the order of other elements.
use super::*;

pub(super) fn candidates(stmt: &Stmt) -> Vec<String> {
    let Stmt::While {
        cond:
            Expr::Binary {
                op: BinOp::Lt,
                lhs,
                rhs,
                ..
            },
        body,
        ..
    } = stmt
    else {
        return vec![];
    };
    let (Expr::Var(lo, _), Expr::Var(hi, _)) = (&**lhs, &**rhs) else {
        return vec![];
    };
    let [
        Stmt::Let { name: mid, .. },
        Stmt::If {
            cond: Expr::Binary { op, lhs, rhs, .. },
            then_blk,
            else_blk: Some(other),
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return vec![];
    };
    let Expr::MethodCall {
        receiver,
        method,
        args,
        ..
    } = &**lhs
    else {
        return vec![];
    };
    let Expr::Var(key, _) = &**rhs else {
        return vec![];
    };
    if method != "get" || args.len() != 1 {
        return vec![];
    }
    let target = |block: &Block, expected: &str| {
        matches!(
            block.stmts.as_slice(),
            [Stmt::Assign { target: LValue::Var(name, _), op: AssignOp::Assign, .. }]
                if name == expected
        )
    };
    let pair = match op {
        BinOp::Lt => ("<", ">="),
        BinOp::Le => ("<=", ">"),
        BinOp::Gt => (">", "<="),
        BinOp::Ge => (">=", "<"),
        _ => return vec![],
    };
    let (left, right) = if target(then_blk, lo) && target(other, hi) {
        pair
    } else if target(then_blk, hi) && target(other, lo) {
        (pair.1, pair.0)
    } else {
        return vec![];
    };
    if let Expr::MethodCall {
        receiver: ids,
        method,
        args,
        ..
    } = &args[0].expr
    {
        if method != "get"
            || args.len() != 1
            || !matches!(&args[0].expr, Expr::Var(v, _) if v == mid)
        {
            return vec![];
        }
        let mut k = String::from("edge");
        while [ids, receiver, lo, hi, key].contains(&&k) {
            k.push('_');
        }
        return vec![
            format!("{hi} <= {ids}.len()"),
            format!(
                "Range.new(0, {ids}.len()).all(|{k}| {k} >= {lo} || {receiver}.get({ids}.get({k})) {left} {key})"
            ),
            format!(
                "Range.new(0, {ids}.len()).all(|{k}| {k} < {hi} || {receiver}.get({ids}.get({k})) {right} {key})"
            ),
        ];
    }
    if !matches!(&args[0].expr, Expr::Var(v, _) if v == mid) {
        return vec![];
    }
    vec![
        format!("{hi} <= {receiver}.len()"),
        format!("{lo} == 0 || {receiver}.get({lo} - 1) {left} {key}"),
        format!("{hi} == {receiver}.len() || {receiver}.get({hi}) {right} {key}"),
    ]
}
