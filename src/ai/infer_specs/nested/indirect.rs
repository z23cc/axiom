//! A permutation built by appending indices, followed by insertion on those indices.
use super::*;

fn length(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if method == "len" && args.is_empty() => Some(receiver),
        _ => None,
    }
}

fn clauses(text: Vec<String>) -> Option<Vec<Expr>> {
    text.iter().map(|s| parse_expr_str(s).ok()).collect()
}

pub(in super::super) fn infer(
    m: &Module,
    idx: usize,
    f: &FnDef,
) -> Option<(Block, Vec<InferredClause>)> {
    let [input, observer] = f.params.as_slice() else {
        return None;
    };
    let [Stmt::Let { name: ids, .. }, init, build, begin, sort] = f.body.stmts.as_slice() else {
        return None;
    };
    let (next, limit, fill) = header(build)?;
    let v = length(limit)?;
    let (i, end, row) = header(sort)?;
    let key = &observer.name;
    if input.name != v
        || observer.ty != TypeExpr::U64
        || length(end)? != ids
        || !zero(init, next)
        || !zero(begin, i)
        || affine::update(fill.stmts.last()?)? != (next, 1)
    {
        return None;
    }
    let [
        Stmt::Let {
            name: j,
            value: Expr::Var(start, _),
            ..
        },
        scan,
        step,
    ] = row.stmts.as_slice()
    else {
        return None;
    };
    let Stmt::While {
        cond: Expr::Binary {
            op: BinOp::And,
            rhs,
            ..
        },
        body,
        ..
    } = scan
    else {
        return None;
    };
    if start != i
        || affine::update(step)? != (i, 1)
        || affine::update(body.stmts.last()?)? != (j, -1)
        || ![build, sort, scan].iter().all(|s| {
            matches!(
                s,
                Stmt::While {
                    decreases: Some(_),
                    ..
                }
            )
        })
    {
        return None;
    }
    let Expr::Binary {
        op: BinOp::Or, lhs, ..
    } = rhs.as_ref()
    else {
        return None;
    };
    let Expr::Binary { op, .. } = lhs.as_ref() else {
        return None;
    };
    let cmp = match op {
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        _ => return None,
    };
    let k = ["edge", "pos", "at", "index", "slot", "cursor", "item"]
        .into_iter()
        .find(|k| ![v, key, ids, next, i, j].contains(k))?;
    let facts = |n: &str| {
        vec![
            format!("{ids}.len() == {n}"),
            format!("Range.new(0, {ids}.len()).all(|{k}| {ids}[{k}] < {n})"),
            format!(
                "{ids}.filter(|{k}| {k} == {key}).count() == (if {key} < {n} {{ 1 }} else {{ 0 }})"
            ),
        ]
    };
    // Original positions break ties in ascending order in both directions.
    let order = |a: &str, b: &str| {
        let (l, r) = (format!("{ids}[{a}]"), format!("{ids}[{b}]"));
        format!("({v}[{l}] {cmp} {v}[{r}]) || (({v}[{l}] == {v}[{r}]) && {l} <= {r})")
    };
    let prefix = |guard: &str| {
        format!(
            "Range.new(1, {ids}.len()).all(|{k}| {guard} || {})",
            order(&format!("{k} - 1"), k)
        )
    };
    let mut build_facts = vec![format!("{next} <= {v}.len()")];
    build_facts.extend(facts(next));
    let complete = facts(&format!("{v}.len()"));
    let mut outer = vec![format!("{i} <= {ids}.len()")];
    outer.extend(complete.clone());
    outer.push(prefix(&format!("{k} >= {i}")));
    let mut inner = vec![format!("{j} <= {i}"), format!("{i} < {ids}.len()")];
    inner.extend(complete);
    inner.push(prefix(&format!("{k} > {i} || {k} == {j}")));
    inner.push(format!(
        "{j} == 0 || {j} == {i} || {}",
        order(&format!("{j} - 1"), &format!("{j} + 1"))
    ));

    let mut probe = m.clone();
    let Item::Fn(target) = &mut probe.items[idx] else {
        return None;
    };
    let mut found = Vec::new();
    let stmts = &mut target.body.stmts;
    append(&mut stmts[2], clauses(build_facts)?, &mut found, &f.name)?;
    append(&mut stmts[4], clauses(outer)?, &mut found, &f.name)?;
    let Stmt::While { body, .. } = &mut stmts[4] else {
        return None;
    };
    append(&mut body.stmts[1], clauses(inner)?, &mut found, &f.name)?;
    let verified = target.body.clone();
    if found.is_empty()
        || check_module(&probe).has_errors()
        || fn_status(&probe, &f.name) != VerifyStatus::Proven
    {
        return None;
    }
    Some((verified, found))
}
