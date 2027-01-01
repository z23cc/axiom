use axiom::ast::{BinOp, Expr, Item, Stmt};
use axiom::{check, fmt, lexer, parser};
use std::fmt::Write;

fn literal(expr: &Expr) -> Option<usize> {
    let Expr::IntLit(n, _) = expr else {
        return None;
    };
    usize::try_from(*n).ok()
}

fn wire(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::TableIndex { table, key, .. } if table == "v" => literal(key),
        _ => None,
    }
}

fn pair(stmt: &Stmt) -> Option<(usize, usize)> {
    let Stmt::If {
        cond:
            Expr::Binary {
                op: BinOp::Gt,
                lhs,
                rhs,
                ..
            },
        ..
    } = stmt
    else {
        return None;
    };
    Some((wire(lhs)?, wire(rhs)?))
}

/// Extract only literal indices. The full module must reproduce the fixed exchange template.
pub fn recognize(source: &str) -> Result<(usize, Vec<(usize, usize)>), String> {
    let module = parser::parse_module(source).map_err(|e| e.message)?;
    let [Item::Fn(sort)] = module.items.as_slice() else {
        return Err("expected a single sort function".into());
    };
    let [
        Expr::Binary {
            op: BinOp::Eq, rhs, ..
        },
    ] = sort.requires.as_slice()
    else {
        return Err("expected requires { v.len() == N }".into());
    };
    let width = literal(rhs)
        .filter(|n| (1..=16).contains(n))
        .ok_or("expected a literal width in 1..=16")?;
    if sort.body.stmts.len() > 256 {
        return Err("at most 256 comparators are allowed".into());
    }

    let mut expected = format!(
        "pure module network\nfn sort(take v: Vec<u64>) -> Vec<u64> requires {{ v.len() == {width} }} {{\n"
    );
    let mut pairs = Vec::with_capacity(sort.body.stmts.len());
    for (at, stmt) in sort.body.stmts.iter().enumerate() {
        let (i, j) = pair(stmt).ok_or_else(|| format!("invalid comparator at position {at}"))?;
        if i >= j || j >= width {
            return Err(format!("expected 0 <= i < j < {width}, got ({i}, {j})"));
        }
        writeln!(
            expected,
            "if v[{i}] > v[{j}] {{
            let t = v[{i}];
            v[{i}] = v[{j}];
            v[{j}] = t;
        }}"
        )
        .unwrap();
        pairs.push((i, j));
    }
    expected.push_str("v\n}");
    let template = parser::parse_module(&expected).map_err(|e| e.message)?;
    if !fmt::same_program(&module, &template) {
        return Err("expected only the fixed sort signature, exchanges and final v".into());
    }
    // Empty extra contracts such as `requires {}` disappear when parsed.
    let tokens = |s: &str| {
        lexer::tokenize(s)
            .map(|ts| ts.into_iter().map(|t| t.kind))
            .map_err(|e| e.message)
    };
    if !tokens(source)?.eq(tokens(&expected)?) {
        return Err("expected the exact sort template apart from comments and spacing".into());
    }
    let checked = check::check_module(&module);
    if checked.has_errors() {
        return Err(format!(
            "sort failed type checking: {:?}",
            checked.diagnostics
        ));
    }
    Ok((width, pairs))
}

#[cfg(test)]
mod tests {
    use super::recognize;

    const SWAP: &str = "if v[0] > v[1] {
        let t = v[0];
        v[0] = v[1];
        v[1] = t;
    }";

    fn network(n: usize, body: &str) -> String {
        format!(
            "pure module network\nfn sort(take v: Vec<u64>) -> Vec<u64> requires {{ v.len() == {n} }} {{
            {body}
            v
        }}"
        )
    }

    #[test]
    fn preserves_order_repetitions_and_comments() {
        let next = SWAP.replace('1', "2").replace('0', "1");
        let body = format!("{SWAP} // v[2] = 0;\n {next}\n{SWAP}");
        assert_eq!(
            recognize(&network(3, &body)).unwrap(),
            (3, vec![(0, 1), (1, 2), (0, 1)])
        );
    }

    #[test]
    fn enforces_width_count_and_wire_bounds() {
        assert_eq!(recognize(&network(1, "")).unwrap(), (1, vec![]));
        let last = SWAP.replace('1', "15");
        assert_eq!(
            recognize(&network(16, &last.repeat(256))).unwrap().1,
            vec![(0, 15); 256]
        );
        for source in [
            network(0, ""),
            network(17, SWAP),
            network(16, &last.repeat(257)),
            network(1, SWAP),
            network(2, &SWAP.replace('1', "0")),
            network(3, &SWAP.replace('0', "2")),
            network(2, &SWAP.replace('1', "18446744073709551616")),
        ] {
            assert!(recognize(&source).is_err());
        }
    }

    #[test]
    fn rejects_any_extra_code_or_change_to_the_exchange() {
        let valid = network(4, SWAP);
        for (old, new) in [
            ("pure module", "module"),
            ("fn sort", "pub fn sort"),
            ("take v", "mut v"),
            ("requires", "requires {} requires"),
            ("requires", "uses { Mem } requires"),
            ("== 4", "== 2 + 2"),
            ("== 4 }", "== 4 } ensures { true }"),
            ("if v", "let x = 0; if v"),
            ("if v", "if true { let v: Vec<u64> = []; } if v"),
            (" > ", " >= "),
            ("v[0] >", "v[1 - 1] >"),
            ("let t = v[0]", "let t = v[1]"),
            ("    v[0] =", "    v[2] ="),
            ("v[1] = t;", "v[1] = v[0];"),
            ("v[1] = t;", "v[1] = t; v.push(t);"),
            ("v[1] = t;\n    }", "v[1] = t; } else { v[0] = 1; }"),
            ("\n            v\n", "\n            []\n"),
        ] {
            let changed = valid.replace(old, new);
            assert_ne!(valid, changed);
            assert!(recognize(&changed).is_err(), "{changed}");
        }
        assert!(recognize(&format!("{valid}\nfn extra() -> u64 {{ 0 }}")).is_err());
    }
}
