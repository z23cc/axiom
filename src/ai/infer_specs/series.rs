//! Closed forms for additions of an arithmetic progression. The expression
//! is only a proposal: inserted arithmetic must itself pass the verifier.
use crate::ast::{BinOp, Expr};

fn literal(expr: &Expr) -> Option<i128> {
    let Expr::IntLit(n, _) = expr else {
        return None;
    };
    u64::try_from(*n).ok().map(i128::from)
}

fn split_constant(expr: &Expr, op: BinOp) -> Option<(&Expr, i128)> {
    let Expr::Binary {
        op: actual,
        lhs,
        rhs,
        ..
    } = expr
    else {
        return None;
    };
    if *actual != op {
        return None;
    }
    if let Some(n) = literal(lhs) {
        Some((rhs, n))
    } else {
        Some((lhs, literal(rhs)?))
    }
}

pub(super) fn relation(term: &Expr, index: &str, acc: &str, seed: &str) -> Option<String> {
    let (linear, b) = split_constant(term, BinOp::Add).unwrap_or((term, 0));
    let (var, k) = split_constant(linear, BinOp::Mul).unwrap_or((linear, 1));
    if k == 0 || !matches!(var, Expr::Var(v, _) if v == index) {
        return None;
    }
    // Sum (k*j + b) for 0 <= j < i. Cancel the factor of two first
    // when possible, so e.g. the odd-number series needs only i*i.
    // Never form i-1: it would underflow on the initial state.
    let divisor = if k % 2 == 0 { 2 } else { 1 };
    let square = k / divisor;
    let correction = (2 * b - k) / divisor;
    let scale = |c: i128| match c {
        1 => Some(index.to_owned()),
        _ => Some(format!("{} * {index}", u64::try_from(c).ok()?)),
    };
    // Clear division rather than asking the solver to combine integer
    // division with polynomial induction. Keep the seed outside the scale.
    let mut left = if seed == "0" {
        acc.to_owned()
    } else {
        format!("({acc} - ({seed}))")
    };
    if divisor == 1 {
        left = format!("2 * {left}");
    }
    let mut right = format!("{} * {index}", scale(square)?);
    if correction != 0 {
        let side = if correction > 0 {
            &mut right
        } else {
            &mut left
        };
        side.push_str(&format!(" + {}", scale(correction.abs())?));
    }
    Some(format!("{left} == {right}"))
}
