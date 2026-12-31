//! A nested traversal has a completed-row prefix and a partial row.
//! Publish both summaries together, after checking the actual nested body.
use super::*;
pub(super) mod indirect;

fn header(stmt: &Stmt) -> Option<(&str, &Expr, &Block)> {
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
    let Expr::Var(index, _) = &**lhs else {
        return None;
    };
    body.tail.is_none().then_some((index, rhs.as_ref(), body))
}

fn zero(stmt: &Stmt, index: &str) -> bool {
    matches!(stmt, Stmt::Let { name, mutable:true, value:Expr::IntLit(0,_), .. } if name == index)
}

fn append(
    stmt: &mut Stmt,
    proposed: impl IntoIterator<Item = Expr>,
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
    let (i, limit, row) = header(outer)?;
    if let Expr::MethodCall {
        receiver,
        method,
        args,
        ..
    } = limit
        && method == "len"
        && args.is_empty()
        && prefix.iter().any(|s| zero(s, i))
    {
        return backward_scan(m, idx, f, i, receiver, row);
    }
    let Expr::Var(n, _) = limit else {
        return None;
    };
    let [init, inner, next_row] = row.stmts.as_slice() else {
        return None;
    };
    let (j, limit, cell) = header(inner)?;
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
    if !input(n) {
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
    let width = fmt::format_expr(limit);
    let (rows, partial) = if matches!(limit, Expr::Var(name, _) if input(name)) {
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
        (
            relation(format!("{i} * {width}"))?,
            relation(format!("{i} * {width} + {j}"))?,
        )
    } else {
        // At the inner header, subtract the partial row to recover the
        // accumulator at row entry. Both this subtraction and the row sum
        // must be safe for every reachable iteration, including empty rows.
        let term = parse_expr_str(&format!("({width}) * {step}")).ok()?;
        let relation = |value: &str| {
            let text = polynomial::relation(&term, i, value, &seed)?;
            clause(m, idx, &text)
        };
        let delta = if step == 1 {
            j.to_string()
        } else {
            format!("{j} * {step}")
        };
        (relation(acc)?, relation(&format!("({acc} - {delta})"))?)
    };
    certify(
        m,
        idx,
        f,
        [clause(m, idx, &format!("{i} <= {n}"))?, rows],
        [clause(m, idx, &format!("{j} <= ({width})"))?, partial],
        [format!("{n} - {i}"), format!("({width}) - {j}")],
    )
}

// A backward scan starts at the outer cursor. A vector write can havoc
// its length, so carry the entry length through both loop headers.
fn backward_scan(
    m: &Module,
    idx: usize,
    f: &FnDef,
    i: &str,
    v: &str,
    row: &Block,
) -> Option<(Block, Vec<InferredClause>)> {
    let [
        Stmt::Let {
            name: j,
            mutable: true,
            value: Expr::Var(start, _),
            ..
        },
        Stmt::While {
            cond:
                Expr::Binary {
                    op: BinOp::And,
                    lhs,
                    rhs: comparison,
                    ..
                },
            body,
            ..
        },
        next,
    ] = row.stmts.as_slice()
    else {
        return None;
    };
    let Expr::Binary {
        op: BinOp::Gt,
        lhs,
        rhs,
        ..
    } = lhs.as_ref()
    else {
        return None;
    };
    if start != i
        || !matches!(lhs.as_ref(),Expr::Var(x,_) if x==j)
        || !matches!(rhs.as_ref(), Expr::IntLit(0, _))
        || affine::update(next)? != (i, 1)
        || affine::update(body.stmts.last()?)? != (j, -1)
        || !f
            .params
            .iter()
            .any(|p| p.name == v && matches!(&p.ty,TypeExpr::Named(t) if t=="Vec" || t=="Vec<u64>"))
        || fn_status(m, &f.name) == VerifyStatus::Proven
    {
        return None;
    }
    let length = clause(m, idx, &format!("{v}.len() == old({v}.len())"))?;
    let mut outer = vec![
        clause(m, idx, &format!("{i} <= {v}.len()"))?,
        length.clone(),
    ];
    let mut inner = vec![
        clause(m, idx, &format!("{j} <= {i}"))?,
        clause(m, idx, &format!("{i} < {v}.len()"))?,
        length,
    ];
    // Carry result counts through both loops. Only change the filter receiver:
    // a closure parameter may have the same spelling as the result binding.
    if let Some(result) = &f.ensures_bind {
        for post in &f.ensures {
            let mut fact = post.clone();
            let Expr::Binary {
                op: BinOp::Eq,
                lhs,
                rhs,
                ..
            } = &mut fact
            else {
                continue;
            };
            if !matches!(**rhs, Expr::Old(..)) {
                continue;
            }
            let Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } = &mut **lhs
            else {
                continue;
            };
            if method != "count" || !args.is_empty() {
                continue;
            }
            let Expr::MethodCall {
                receiver: name,
                method,
                ..
            } = &mut **receiver
            else {
                continue;
            };
            if method == "filter" && name == result {
                *name = v.to_owned();
                outer.push(fact.clone());
                inner.push(fact);
            }
        }
    }
    let measures = [format!("{v}.len() - {i}"), j.clone()];
    if let Some(proved) = certify(m, idx, f, outer.clone(), inner.clone(), measures.clone()) {
        return Some(proved);
    }
    if !f
        .ensures
        .iter()
        .any(|e| matches!(e,Expr::MethodCallExpr{method,..} if method=="all"))
    {
        return None;
    }
    let Expr::Binary { op, .. } = comparison.as_ref() else {
        return None;
    };
    let order = match op {
        BinOp::Gt | BinOp::Ge => "<=",
        BinOp::Lt | BinOp::Le => ">=",
        _ => return None,
    };
    // The prefix has at most one disordered edge, ending at j. Its
    // neighbours must already be ordered across the gap when j moves.
    let k = ["edge", "pos", "at", "index"]
        .into_iter()
        .find(|k| ![v, i, j.as_str()].contains(k))?;
    let prefix = |guard: &str| {
        parse_expr_str(&format!(
            "Range.new(1, {v}.len()).all(|{k}| {guard} || {v}[{k} - 1] {order} {v}[{k}])"
        ))
        .ok()
    };
    outer.push(prefix(&format!("{k} >= {i}"))?);
    inner.push(prefix(&format!("{k} > {i} || {k} == {j}"))?);
    inner.push(clause(
        m,
        idx,
        &format!("{j} == 0 || {j} == {i} || {v}.get({j} - 1) {order} {v}.get({j} + 1)"),
    )?);
    certify(m, idx, f, outer, inner, measures)
}

fn certify(
    m: &Module,
    idx: usize,
    f: &FnDef,
    outer_facts: impl IntoIterator<Item = Expr>,
    inner_facts: impl IntoIterator<Item = Expr>,
    measures: [String; 2],
) -> Option<(Block, Vec<InferredClause>)> {
    let mut probe = m.clone();
    let Item::Fn(target) = &mut probe.items[idx] else {
        return None;
    };
    let mut found = vec![];
    let outer = target.body.stmts.last_mut()?;
    append(outer, outer_facts, &mut found, &f.name)?;
    let Stmt::While { body, .. } = outer else {
        return None;
    };
    append(body.stmts.get_mut(1)?, inner_facts, &mut found, &f.name)?;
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
        *decreases = Some(clause(m, idx, &measures[0])?);
    }
    let Stmt::While { decreases, .. } = &mut body.stmts[1] else {
        return None;
    };
    if decreases.is_none() {
        *decreases = Some(clause(m, idx, &measures[1])?);
    }
    (fn_status(&probe, &f.name) == VerifyStatus::Proven).then_some((verified, found))
}
