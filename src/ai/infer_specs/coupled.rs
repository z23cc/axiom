//! A running sum whose next term is maintained by a separate recurrence.
use super::affine::update;
use crate::ast::{AssignOp, BinOp, Expr, FnDef, LValue, ParamMode, Stmt, TypeExpr};

fn addition(stmt: &Stmt) -> Option<(&str, &str)> {
    let Stmt::Assign {
        target: LValue::Var(sum, _),
        op,
        value,
        ..
    } = stmt
    else {
        return None;
    };
    let term = match (op, value) {
        (AssignOp::AddAssign, Expr::Var(name, _)) => name,
        (
            AssignOp::Assign,
            Expr::Binary {
                op: BinOp::Add,
                lhs,
                rhs,
                ..
            },
        ) => {
            let (Expr::Var(a, _), Expr::Var(b, _)) = (lhs.as_ref(), rhs.as_ref()) else {
                return None;
            };
            if a == sum {
                b
            } else if b == sum {
                a
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some((sum, term))
}

fn seed(f: &FnDef, index: usize, var: &str) -> Option<String> {
    for stmt in f.body.stmts[..index].iter().rev() {
        let Stmt::Let {
            name,
            value,
            mutable,
            ty,
            ..
        } = stmt
        else {
            return None;
        };
        if name != var {
            continue;
        }
        if !mutable || !matches!(ty, None | Some(TypeExpr::U64)) {
            return None;
        }
        return match value {
            Expr::IntLit(n, _) => Some(u64::try_from(*n).ok()?.to_string()),
            Expr::Var(v, _)
                if f.params.iter().any(|p| {
                    p.name == *v && p.mode == ParamMode::Read && p.ty == TypeExpr::U64
                }) =>
            {
                Some(v.clone())
            }
            _ => None,
        };
    }
    None
}

pub(super) fn candidates(f: &FnDef, index: usize) -> Vec<String> {
    let Some(Stmt::While {
        cond: Expr::Binary {
            op: BinOp::Lt, lhs, ..
        },
        body,
        ..
    }) = f.body.stmts.get(index)
    else {
        return vec![];
    };
    let (Expr::Var(i, _), [a, b, advance], None) =
        (lhs.as_ref(), body.stmts.as_slice(), &body.tail)
    else {
        return vec![];
    };
    if update(advance) != Some((i.as_str(), 1)) || seed(f, index, i).as_deref() != Some("0") {
        return vec![];
    }
    let (sum, term, k, term_first) = match (addition(a), update(b), update(a), addition(b)) {
        (Some((sum, t)), Some((v, k)), _, _) if t == v => (sum, t, k, false),
        (_, _, Some((v, k)), Some((sum, t))) if t == v => (sum, t, k, true),
        _ => return vec![],
    };
    if k <= 0 || sum == term || sum == i || term == i {
        return vec![];
    }
    let (Some(first), Some(base)) = (seed(f, index, term), seed(f, index, sum)) else {
        return vec![];
    };

    let change = if k == 1 {
        i.clone()
    } else {
        format!("{i} * {k}")
    };
    let linear = if first == "0" {
        change
    } else {
        format!("{first} + {change}")
    };

    // 2(sum - base) = 2*i*first + k*i² ± k*i. Move the negative
    // correction to the left to avoid i-1 at entry. Cancel 2 for even k.
    let odd = k % 2 != 0;
    let factor = if odd { k } else { k / 2 };
    let correction = if factor == 1 {
        i.clone()
    } else {
        format!("{factor} * {i}")
    };
    let mut left = if base == "0" {
        sum.to_string()
    } else {
        format!("({sum} - {base})")
    };
    if odd {
        left = format!("2 * {left}");
    }
    let mut right = format!("{correction} * {i}");
    if first != "0" {
        let scale = if odd { "2 * " } else { "" };
        right = format!("{scale}{i} * {first} + {right}");
    }
    let side = if term_first { &mut right } else { &mut left };
    side.push_str(&format!(" + {correction}"));
    vec![format!("{term} == {linear}"), format!("{left} == {right}")]
}
