use axiom::ast::{BinOp, Expr, Item, Module, Stmt};
use axiom::{check, fmt, lexer, parser};
use std::collections::BTreeSet;

// Only the four bindings, the comparison and the presence of measures vary.
// Rebuild every use from its binding, never from the expression being checked.
fn template(module: &Module) -> Option<(BinOp, String)> {
    let [Item::Fn(sort)] = module.items.as_slice() else {
        return None;
    };
    let [param] = sort.params.as_slice() else {
        return None;
    };
    let v = &param.name;
    let [
        Stmt::Let { name: i, .. },
        Stmt::While {
            body: outer,
            decreases: outer_dec,
            ..
        },
    ] = sort.body.stmts.as_slice()
    else {
        return None;
    };
    let [
        Stmt::Let { name: j, .. },
        Stmt::While {
            cond,
            body: inner,
            decreases: inner_dec,
            ..
        },
        _,
    ] = outer.stmts.as_slice()
    else {
        return None;
    };
    let [Stmt::Let { name: t, .. }, _, _, _] = inner.stmts.as_slice() else {
        return None;
    };
    if BTreeSet::from([&sort.name, v, i, j, t]).len() != 5 {
        return None;
    }
    let Expr::Binary {
        op: BinOp::And,
        rhs,
        ..
    } = cond
    else {
        return None;
    };
    let Expr::Binary { op, .. } = rhs.as_ref() else {
        return None;
    };
    if !matches!(op, BinOp::Gt | BinOp::Ge | BinOp::Lt | BinOp::Le) {
        return None;
    }
    let outer_measure = match outer_dec {
        Some(_) => format!(" decreases {{ {v}.len() - {i} }}"),
        None => String::new(),
    };
    let inner_measure = match inner_dec {
        Some(_) => format!(" decreases {{ {j} }}"),
        None => String::new(),
    };
    let comparison = op.as_str();
    let expected = format!(
        "pure module insertion
         fn sort(take {v}: Vec<u64>) -> Vec<u64> {{
             let mut {i}: u64 = 0;
             while {i} < {v}.len(){outer_measure} {{
                 let mut {j} = {i};
                 while {j} > 0 && {v}.get({j} - 1) {comparison} {v}.get({j}){inner_measure} {{
                     let {t} = {v}.get({j} - 1);
                     {v}.set({j} - 1, {v}.get({j}));
                     {v}.set({j}, {t});
                     {j} -= 1;
                 }}
                 {i} += 1;
             }}
             {v}
         }}"
    );
    Some((*op, expected))
}

pub fn recognize(source: &str) -> Result<BinOp, String> {
    let module = parser::parse_module(source).map_err(|e| e.message)?;
    let (op, expected) =
        template(&module).ok_or("expected nested insertion loops with distinct bindings")?;
    let reference = parser::parse_module(&expected).map_err(|e| e.message)?;
    if !fmt::same_program(&module, &reference) {
        return Err("expected the fixed insertion sort signature, guards, swaps and steps".into());
    }
    // The parser discards empty clauses and accepts unbraced measures.
    let tokens = |s: &str| {
        lexer::tokenize(s)
            .map(|ts| ts.into_iter().map(|t| t.kind))
            .map_err(|e| e.message)
    };
    if !tokens(source)?.eq(tokens(&expected)?) {
        return Err("unexpected syntax in insertion sort template".into());
    }
    let checked = check::check_module(&module);
    if checked.has_errors() {
        return Err(format!(
            "sort failed type checking: {:?}",
            checked.diagnostics
        ));
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SORT: &str = include_str!("sort.ax");

    #[test]
    fn recognizes_each_comparison_and_independent_measures() {
        assert_eq!(recognize(SORT).unwrap(), BinOp::Gt);
        for op in [BinOp::Gt, BinOp::Ge, BinOp::Lt, BinOp::Le] {
            for outer in ["", " decreases { v.len() - i }"] {
                for inner in ["", " decreases { j }"] {
                    let source = SORT
                        .replace("v.len() {", &format!("v.len(){outer} {{"))
                        .replace(
                            " > v.get(j) {",
                            &format!(" {} v.get(j){inner} {{", op.as_str()),
                        );
                    assert_eq!(recognize(&source).unwrap(), op, "{source}");
                }
            }
        }
    }

    #[test]
    fn follows_renamed_bindings_even_when_original_names_are_reused() {
        let renamed = "pure module insertion
fn sort(take j: Vec<u64>) -> Vec<u64> {
    let mut v: u64 = 0;
    while v < j.len() decreases { j.len() - v } {
        let mut cursor = v;
        while cursor > 0 && j.get(cursor - 1) <= j.get(cursor) decreases { cursor } {
            let i = j.get(cursor - 1); // keep the old left value
            j.set(cursor - 1, j.get(cursor));
            j.set(cursor, i);
            cursor -= 1;
        }
        v += 1;
    }
    j
}";
        assert_eq!(recognize(renamed).unwrap(), BinOp::Le);
        assert!(recognize(&renamed.replace("decreases { cursor }", "decreases { v }")).is_err());
    }

    #[test]
    fn rejects_shadowing_and_reserved_bindings() {
        for name in ["i", "j", "v", "sort", "Vec"] {
            let source = SORT
                .replace("let t =", &format!("let {name} ="))
                .replace("set(j, t)", &format!("set(j, {name})"));
            assert!(recognize(&source).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_changes_to_scope_contract_guards_and_execution() {
        for (old, new) in [
            ("pure module insertion", "module insertion"),
            ("fn sort", "pub fn sort"),
            ("take v", "mut v"),
            ("-> Vec<u64> {", "-> Vec<u64> requires {} {"),
            ("-> Vec<u64> {", "-> Vec<u64> ensures { true } {"),
            ("i: u64 = 0", "i: u64 = 1"),
            ("i < v.len()", "i <= v.len()"),
            ("v.len() {", "v.len() decreases { i } {"),
            ("v.len() {", "v.len() invariant {} {"),
            ("j = i", "j = 0"),
            ("j > 0 &&", "j >= 0 &&"),
            ("j > 0 &&", "j > 0 ||"),
            ("> v.get(j)", "== v.get(j)"),
            ("> v.get(j)", "> v.get(i)"),
            ("v.get(j) {", "v.get(j) decreases j {"),
            ("v.get(j) {", "v.get(j) decreases { i } {"),
            ("let t = v.get(j - 1)", "let t = v.get(j)"),
            ("set(j - 1,", "set(i,"),
            ("set(j, t)", "set(j, 0)"),
            ("j -= 1;", "j -= 1; v.push(t);"),
            ("j -= 1;", "j -= 0;"),
            ("i += 1;", "i += 2;"),
            ("\n    v\n", "\n    Vec.new()\n"),
        ] {
            let source = SORT.replace(old, new);
            assert_ne!(source, SORT);
            assert!(recognize(&source).is_err(), "{source}");
        }
        assert!(recognize(&format!("{SORT}\nfn extra() -> u64 {{ 0 }}")).is_err());
    }
}
