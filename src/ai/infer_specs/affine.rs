//! Propose relations for additive recurrences. Only the caller's whole-function proof can accept them.
use crate::ast::{AssignOp, BinOp, Expr, FnDef, LValue, ParamMode, Stmt, TypeExpr};
use std::collections::{BTreeMap, BTreeSet};

fn increment(stmt: &Stmt) -> Option<(&str, bool, &Expr)> {
    let Stmt::Assign {
        target: LValue::Var(name, _),
        op,
        value,
        ..
    } = stmt
    else {
        return None;
    };
    let same = |e: &Expr| matches!(e, Expr::Var(v, _) if v == name);
    let (subtract, amount) = match (op, value) {
        (AssignOp::AddAssign, e) => (false, e),
        (AssignOp::SubAssign, e) => (true, e),
        (AssignOp::Assign, Expr::Binary { op, lhs, rhs, .. }) => match op {
            BinOp::Add if same(lhs) => (false, rhs.as_ref()),
            BinOp::Add if same(rhs) => (false, lhs.as_ref()),
            BinOp::Sub if same(lhs) => (true, rhs.as_ref()),
            _ => return None,
        },
        _ => return None,
    };
    Some((name, subtract, amount))
}

pub(super) fn update(stmt: &Stmt) -> Option<(&str, i128)> {
    let (name, subtract, amount) = increment(stmt)?;
    let Expr::IntLit(n, _) = amount else {
        return None;
    };
    if *n <= 0 || *n > i128::from(u64::MAX) {
        return None;
    }
    Some((name, if subtract { -*n } else { *n }))
}

pub(super) fn candidates(f: &FnDef, index: usize) -> Vec<String> {
    let stmts = &f.body.stmts;
    let Some(Stmt::While {
        cond: Expr::Binary { op, lhs, .. },
        body,
        ..
    }) = stmts.get(index)
    else {
        return vec![];
    };
    let Expr::Var(counter, _) = lhs.as_ref() else {
        return vec![];
    };
    if stmts
        .iter()
        .filter(|s| matches!(s, Stmt::While { .. }))
        .count()
        != 1
    {
        return vec![];
    }
    let mut steps = body
        .stmts
        .iter()
        .filter_map(update)
        .filter(|(name, _)| *name == counter);
    let Some((_, step)) = steps.next() else {
        return vec![];
    };
    if steps.next().is_some() || !matches!((op, step.signum()), (BinOp::Lt, 1) | (BinOp::Gt, -1)) {
        return vec![];
    }

    let params: BTreeSet<_> = f
        .params
        .iter()
        .filter(|p| p.mode == ParamMode::Read && matches!(p.ty, TypeExpr::U64 | TypeExpr::I64))
        .map(|p| p.name.clone())
        .collect();
    let mut initial = BTreeMap::new();
    for stmt in &stmts[..index] {
        if let Stmt::Let {
            mutable: true,
            name,
            ty: None | Some(TypeExpr::U64 | TypeExpr::I64),
            value,
            ..
        } = stmt
        {
            if super::expr_uses_only_params_and_pure_ops(value, &params) {
                initial.insert(name.as_str(), crate::fmt::format_expr(value));
            }
        }
    }
    let Some(start) = initial.get(counter.as_str()) else {
        return vec![];
    };
    let distance = if step < 0 {
        format!("({start} - {counter})")
    } else if start == "0" {
        counter.clone()
    } else {
        format!("({counter} - {start})")
    };

    // Direct updates get first choice of the budget. A branch may run only
    // sometimes, so its apparent stride is deliberately just a hypothesis.
    let branches = body
        .stmts
        .iter()
        .flat_map(|stmt| match stmt {
            Stmt::If {
                then_blk, else_blk, ..
            } => [Some(then_blk), else_blk.as_ref()],
            _ => [None, None],
        })
        .flatten()
        .flat_map(|block| &block.stmts);
    let mut found = Vec::new();
    for (name, delta) in body.stmts.iter().chain(branches).filter_map(update) {
        let Some(seed) = initial.get(name) else {
            continue;
        };
        if name == counter || delta % step != 0 {
            continue;
        }
        // Keep the slope integral without adding a division or scaling the
        // accumulator, either of which can introduce extra proof obligations.
        let slope = (delta / step).abs();
        let change = if slope == 1 {
            distance.clone()
        } else {
            format!("{distance} * {slope}")
        };
        let rhs = if delta < 0 {
            format!("{seed} - {change}")
        } else if seed == "0" {
            change
        } else {
            format!("{seed} + {change}")
        };
        let text = format!("{name} == {rhs}");
        if !found.contains(&text) {
            found.push(text);
            if found.len() == 8 {
                break;
            }
        }
    }
    if start == "0" && body.tail.is_none() && found.len() < super::MAX_LOOP_RELATIONS {
        found.extend(series_relation(&body.stmts, counter, &initial));
    }
    found
}

fn series_relation(
    stmts: &[Stmt],
    counter: &str,
    initial: &BTreeMap<&str, String>,
) -> Option<String> {
    // Only use the pre-increment index for a straight-line prefix sum.
    let [add, advance] = stmts else { return None };
    if update(advance)? != (counter, 1) {
        return None;
    }
    let (name, false, term) = increment(add)? else {
        return None;
    };
    let seed = initial.get(name)?;
    super::polynomial::relation(term, counter, name, seed)
}

#[cfg(test)]
mod tests {
    use super::candidates;
    use crate::{
        ast::{Item, Stmt},
        parser::{parse_expr_str, parse_module},
    };

    fn proposals(body: &str) -> Vec<String> {
        let source = format!("module records\nfn total(start: u64, n: u64) -> u64 {{ {body} }}");
        let module = parse_module(&source).unwrap();
        let Item::Fn(f) = &module.items[0] else {
            unreachable!()
        };
        let index = f
            .body
            .stmts
            .iter()
            .position(|s| matches!(s, Stmt::While { .. }))
            .unwrap();
        let result = candidates(f, index);
        for relation in &result {
            parse_expr_str(relation).unwrap();
        }
        result
    }

    #[test]
    fn direct_updates_precede_deduplicated_branch_hypotheses() {
        let body = "let mut i: u64 = 0; let mut a: u64 = start; let mut b: u64 = 0;
            let mut capped: u64 = 0;
            while i < n invariant { i <= n } {
                if capped < 10 { capped += 1; }
                if capped < 20 { capped = capped + 1; }
                a += 8; b = 2 + b; i += 1;
            }
            a + b";
        assert_eq!(
            proposals(body),
            ["a == start + i * 8", "b == i * 2", "capped == i"]
        );
    }

    #[test]
    fn direction_initial_offsets_and_integral_slopes() {
        let down = "let mut i = n; let mut a = 0; let mut b = start;
            while i > 0 { i = i - 2; a += 4; b -= 2; } a + b";
        assert_eq!(
            proposals(down),
            ["a == (n - i) * 2", "b == start - (n - i)"]
        );
        let up = "let mut i = start; let mut a = 0; let mut b = 0;
            while i < n { i = i + 2; a += 2; b += 3; } a + b";
        assert_eq!(proposals(up), ["a == (i - start)"]);
    }

    #[test]
    fn no_stride_for_stalled_ambiguous_or_wrong_direction_counter() {
        for step in ["i += 0;", "i += n;", "i -= 1;", "i += 1; i += 1;"] {
            let body = format!("let mut i = 0; let mut a = 0; while i < n {{ {step} a += 2; }} a");
            assert!(proposals(&body).is_empty(), "{step}");
        }
    }

    #[test]
    fn first_eight_distinct_relations_in_source_order() {
        let mut body = "let mut i = 0;".to_owned();
        for k in 0..10 {
            body.push_str(&format!("let mut a{k} = 0;"));
        }
        body.push_str("while i < n { i += 1;");
        for k in (0..10).rev() {
            body.push_str(&format!("a{k} += 1;"));
        }
        body.push_str("} a0");
        let result = proposals(&body);
        assert_eq!(result.len(), 8);
        assert_eq!(result[0], "a9 == i");
        assert_eq!(result[7], "a2 == i");
    }
}
