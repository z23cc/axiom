mod support;
use support::cli;

#[test]
fn circular_preconditions_and_refinements_are_rejected() {
    for items in [
        "type A = u64 where g(self);
         fn g(x: A) -> bool { true }",
        "fn f(x: u64) -> u64 requires { f(x) > 0 } { 1 }",
        "fn f(x: u64) -> bool requires { g(x) } { true }
         fn g(x: u64) -> bool requires { f(x) } { true }",
        "type A = u64 where g(self);
         type B = u64 where h(self);
         fn g(x: B) -> bool { true }
         fn h(x: A) -> bool { true }",
        "type A = u64 where g(self);
         fn g(x: A) -> bool requires { x > 0 } { true }",
        "fn f(x: u64) -> u64 requires { f(x) > 0 || x == 0 } { 1 }",
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ 1 }}");
        let (out, _) = cli(&source, &["check"], 2);
        assert!(out.contains("[CIRCULAR_CONDITION]"), "{source}\n{out}");
    }
    let valid = "module m
        type A = u64 where g(self) > 0;
        fn g(x: u64) -> A { h(x) }
        fn h(x: u64) -> A { 1 }
        fn main() -> u64 { 1 }";
    let (out, _) = cli(valid, &["check"], 0);
    for name in ["g", "h"] {
        assert!(
            out.lines()
                .any(|line| line.contains("Proven") && line.contains(&format!(" {name}#"))),
            "{out}"
        );
    }
    for source in [
        "module m
         type A = u64 where g(self);
         fn g(x: u64) -> bool { x > 3 }
         fn f(x: A) -> u64 ensures |r| { r > 3 } { x }
         fn main() -> u64 { f(5) }",
        "module m
         type A = u64 where ok(self) > 0;
         struct S { v: u64 }
         fn ok(x: u64) -> u64 { let s = S{v: x}; s.v }
         fn g(x: A) -> A { x }
         fn main() -> u64 { g(3) }",
    ] {
        cli(source, &["check"], 0);
    }
}

#[test]
fn a_condition_can_call_its_function_behind_a_guard() {
    let slow = "fn slow(n: u64) -> bool { let mut i = 0; while i < n { i = i + 1; } i == n }";
    for (items, value) in [
        (
            "fn f(n: u64) -> u64 requires { slow(n) && (n == 0 || f(n - 1) > 0) } { n + 1 }
             fn main() -> u64 { f(3) }",
            4,
        ),
        (
            "type Down = u64 where slow(self) && (self == 0 || ok(self - 1));
             fn ok(n: Down) -> bool { n < 100 }
             fn main() -> u64 { if ok(3) { 1 } else { 0 } }",
            1,
        ),
    ] {
        let (out, _) = cli(&format!("module m\n{slow}\n{items}"), &["run"], 0);
        assert!(
            out.trim_end().ends_with(&format!("=> {value}")),
            "{items}\n{out}"
        );
    }
}

#[test]
fn recursive_postconditions_request_simulation() {
    for (source, name) in [
        ("module m
          fn f(x: u64) -> u64 ensures |r| { r == f(x) } { x }
          fn main() -> u64 { f(1) }", "f"),
        ("module m
          type A = u64 where g(self) > 0;
          fn g(x: u64) -> A ensures |r| { r > 0 } { 1 }
          fn main() -> u64 { g(1) }", "g"),
        ("module m
          fn sum(n: u64) -> u64 requires { n < 100 } ensures |r| { n == 0 || r == n + sum(n - 1) } decreases n { if n == 0 { 0 } else { n + sum(n - 1) } }
          fn main() -> u64 { sum(3) }", "sum"),
    ] {
        let (out, _) = cli(source, &["check"], 2);
        assert!(out.contains("Needs Tier 2"), "{out}");
        assert!(out.contains(&format!("a condition of `{name}` calls `{name}`")), "{out}");
    }
}

#[test]
fn holes_distinguishes_skipped_checks_from_ordinary_type_errors() {
    for args in [&["holes"][..], &["holes", "--json"]] {
        let hole = "fn f(x: u64) -> u64 { ?h }";
        for (items, main, code) in [
            ("type A = B; type B = A;", "1", "RECURSIVE_TYPE_ALIAS"),
            (
                "struct Box<T> { v: T }\nfn g<T>(x: T, n: u64) -> u64 { g(Box<T> { v: x }, n) }",
                "g(1, 2)",
                "ENDLESS_GENERIC_FN",
            ),
        ] {
            let source = format!("module m\n{items}\n{hole}\nfn main() -> u64 {{ {main} }}");
            let (out, err) = cli(&source, args, 2);
            assert!(out.is_empty(), "{out}");
            assert!(err.contains(&format!("[{code}]")), "{err}");
        }
        let source =
            format!("module m\n{hole}\nfn k(x: u64) -> str {{ x }}\nfn main() -> u64 {{ 1 }}");
        let (out, _) = cli(&source, args, 0);
        if args.contains(&"--json") {
            let json: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(json["typed_holes"][0]["id"], "h");
        } else {
            assert!(out.contains("?h in `f`"), "{out}");
        }
    }
}
