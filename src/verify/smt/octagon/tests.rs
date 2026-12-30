use super::*;

fn variables() -> Symbols {
    let mut s = Symbols::default();
    s.add("x".into(), "Int", None);
    s.add("y".into(), "Int", None);
    s
}

fn obligation(assumptions: &[&str], goal: &str) -> Obligation {
    Obligation {
        clause_label: String::new(),
        fault_kind: String::new(),
        extra_assumptions: assumptions.iter().map(|s| s.to_string()).collect(),
        path_conds: vec![],
        assertion: goal.into(),
        suggestions: vec![],
        inspect_exprs: vec![],
    }
}

#[test]
fn integer_consistency_requires_opposite_rounded_bounds() {
    let s = variables();
    for k in -5i32..=5 {
        let rhs = if k < 0 {
            format!("(- {})", -k)
        } else {
            k.to_string()
        };
        let a = ["(= x y)".into(), format!("(= (+ x y) {rhs})")];
        assert_eq!(entry_sat(&s, &a), k % 2 == 0);
    }
    let ob = obligation(&["(<= (+ x x) (- 3))", "(>= y 1)"], "(<= (- x y) (- 3))");
    assert!(proves(&s, &ob));
}

#[test]
fn only_positive_conjuncts_can_be_dropped() {
    let mut s = variables();
    s.add("!2".to_string(), "Int", Some("(* x x)".into()));
    for a in [
        "(or (> x 0) (< (* y y) 1))",
        "(not (and (<= x 0) (< (* y y) 1)))",
        "(= !2 (- 1))",
        "(not (= x 0))",
    ] {
        assert!(!entry_sat(&s, &[a.into()]));
        assert!(!proves(&s, &obligation(&[a], "(> x 0)")));
    }
    let a = "(and (< (* y y) 1) (> x 0))";
    assert!(!entry_sat(&s, &[a.into()]));
    assert!(proves(&s, &obligation(&[a], "(not (= x 0))")));
    assert!(!proves(
        &s,
        &obligation(&[a], "(and (> x 0) (< (* y y) 1))")
    ));
    let mut ob = obligation(&["(>= x 0)"], "(and (>= x 0) (< x y))");
    assert!(!proves(&s, &ob));
    ob.path_conds.push("(not (>= x y))".into());
    assert!(proves(&s, &ob));
}

#[test]
fn arithmetic_limits_and_large_contexts_defer_to_z3() {
    let mut s = variables();
    let big = i128::MAX;
    assert!(!entry_sat(&s, &[format!("(<= x {big})")]));
    assert!(!entry_sat(&s, &[format!("(= (+ {big} 1) 0)")]));
    let a = [format!("(<= (- x y) {big})"), "(<= (+ x y) 1)".into()];
    assert!(!entry_sat(&s, &a));
    for i in 0..MAX_SYMBOLS {
        s.add(format!("v{i}"), "Int", None);
    }
    assert!(!entry_sat(&s, &[]));
    assert!(!proves(&s, &obligation(&[], "true")));
}

#[test]
fn small_integer_systems_match_exhaustive_search() {
    let s = variables();
    let mut seed = 37u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 16
    };
    for _ in 0..512 {
        let mut points: Vec<_> = (-3..=3)
            .flat_map(|x| (-3..=3).map(move |y| (x, y)))
            .collect();
        let mut assumptions = vec![
            "(and (>= x (- 3)) (<= x 3))".into(),
            "(and (>= y (- 3)) (<= y 3))".into(),
        ];
        for idx in 0..5 {
            let (a, b, term) = match next() % 6 {
                0 => (1, 0, "x"),
                1 => (0, 1, "y"),
                2 => (1, 1, "(+ x y)"),
                3 => (1, -1, "(- x y)"),
                4 => (-1, -1, "(- (- x) y)"),
                _ => (2, 0, "(+ x x)"),
            };
            let k = (next() % 9) as i32 - 4;
            let n = if k < 0 {
                format!("(- {})", -k)
            } else {
                k.to_string()
            };
            let op = ["<", "<=", ">", ">=", "="][next() as usize % 5];
            let pred = |&(x, y): &(i32, i32)| {
                let v = a * x + b * y;
                match op {
                    "<" => v < k,
                    "<=" => v <= k,
                    ">" => v > k,
                    ">=" => v >= k,
                    _ => v == k,
                }
            };
            let formula = format!("({op} {term} {n})");
            let mut ob = obligation(&[], &formula);
            ob.extra_assumptions.clone_from(&assumptions);
            assert_eq!(proves(&s, &ob), points.iter().all(pred), "{ob:?}");
            if idx == 4 {
                break;
            }
            points.retain(pred);
            assumptions.push(formula);
            assert_eq!(
                entry_sat(&s, &assumptions),
                !points.is_empty(),
                "{assumptions:?}"
            );
        }
    }
}
