//! A rectangular traversal has a completed-row prefix and a partial row.
//! Publish both summaries together, after checking the actual nested body.
use super::*;

fn header(stmt: &Stmt) -> Option<(&str, &str, &Block)> {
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
        return None;
    };
    let (Expr::Var(index, _), Expr::Var(limit, _)) = (&**lhs, &**rhs) else {
        return None;
    };
    body.tail.is_none().then_some((index, limit, body))
}

fn zero(stmt: &Stmt, index: &str) -> bool {
    matches!(stmt, Stmt::Let { name, mutable:true, value:Expr::IntLit(0,_), .. } if name == index)
}

fn append(
    stmt: &mut Stmt,
    proposed: [Expr; 2],
    found: &mut Vec<InferredClause>,
    name: &str,
) -> Option<()> {
    let Stmt::While { invariants, .. } = stmt else {
        return None;
    };
    for expr in proposed {
        if invariants.iter().any(|e| same_meaning(e, &expr)) {
            continue;
        }
        found.push(InferredClause {
            fn_name: name.into(),
            kind: "invariant".into(),
            clause: fmt::clause_source(&expr),
            z3_proven: true,
        });
        invariants.push(expr);
    }
    Some(())
}

pub(super) fn infer(m: &Module, idx: usize, f: &FnDef) -> Option<(Block, Vec<InferredClause>)> {
    let (outer, prefix) = f.body.stmts.split_last()?;
    let (i, n, row) = header(outer)?;
    let [init, inner, next_row] = row.stmts.as_slice() else {
        return None;
    };
    let (j, width, cell) = header(inner)?;
    let [add, next_cell] = cell.stmts.as_slice() else {
        return None;
    };
    let (acc, step) = affine::update(add)?;
    if step <= 0
        || affine::update(next_cell)? != (j, 1)
        || affine::update(next_row)? != (i, 1)
        || !zero(init, j)
        || !prefix.iter().any(|s| zero(s, i))
    {
        return None;
    }
    let input = |x: &str| {
        f.params
            .iter()
            .any(|p| p.name == x && p.mode == ParamMode::Read && p.ty == TypeExpr::U64)
    };
    if !input(n) || !input(width) {
        return None;
    }
    let seed = prefix.iter().find_map(|s| match s {
        Stmt::Let {
            name,
            mutable: true,
            value,
            ..
        } if name == acc => match value {
            Expr::IntLit(v, _) if *v >= 0 => Some(v.to_string()),
            Expr::Var(x, _) if input(x) => Some(x.clone()),
            _ => None,
        },
        _ => None,
    })?;
    if fn_status(m, &f.name) == VerifyStatus::Proven {
        return None;
    }
    let relation = |count: String| {
        let delta = if step == 1 {
            count
        } else {
            format!("({count}) * {step}")
        };
        let total = if seed == "0" {
            delta
        } else {
            format!("{seed} + {delta}")
        };
        clause(m, idx, &format!("{acc} == {total}"))
    };
    let mut probe = m.clone();
    let Item::Fn(target) = &mut probe.items[idx] else {
        return None;
    };
    let mut found = vec![];
    let outer = target.body.stmts.last_mut()?;
    append(
        outer,
        [
            clause(m, idx, &format!("{i} <= {n}"))?,
            relation(format!("{i} * {width}"))?,
        ],
        &mut found,
        &f.name,
    )?;
    let Stmt::While { body, .. } = outer else {
        return None;
    };
    append(
        &mut body.stmts[1],
        [
            clause(m, idx, &format!("{j} <= {width}"))?,
            relation(format!("{i} * {width} + {j}"))?,
        ],
        &mut found,
        &f.name,
    )?;
    let verified = target.body.clone();
    if found.is_empty()
        || check_module(&probe).has_errors()
        || fn_status(&probe, &f.name) != VerifyStatus::Proven
    {
        return None;
    }
    // Measures belong only to the termination probe. Keep handwritten ones.
    let Item::Fn(target) = &mut probe.items[idx] else {
        return None;
    };
    let Stmt::While {
        body, decreases, ..
    } = target.body.stmts.last_mut()?
    else {
        return None;
    };
    if decreases.is_none() {
        *decreases = Some(clause(m, idx, &format!("{n} - {i}"))?);
    }
    let Stmt::While { decreases, .. } = &mut body.stmts[1] else {
        return None;
    };
    if decreases.is_none() {
        *decreases = Some(clause(m, idx, &format!("{width} - {j}"))?);
    }
    (fn_status(&probe, &f.name) == VerifyStatus::Proven).then_some((verified, found))
}
