#[path = "support/engines.rs"]
mod engines;
mod support;
use support::cli;

#[test]
fn circular_preconditions_and_refinements_are_rejected() {
    for items in [
        "type A = u64 where g(self);
         fn g(x: A) -> bool { true }",
        "fn g(x: B) -> bool { x < 50 }
         type A = u64 where g(self);
         type B = A where self < 100;",
        "type A = u64 where g(taint(self));
         fn g(x: Tainted<A>) -> bool { true }",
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
         fn ok(x: u64) -> u64 { let s = new S{v: x}; s.v }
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

/// `Str.len(Str.trim(s))` keeps the proof from deciding these conditions before the run.
#[test]
fn old_reads_a_container_as_it_was_on_entry() {
    let vec = "let mut v = [7]; f(mut v, \"ab\")";
    let map = "let mut m = Map<u64, u64>.new(); m[1] = 5; f(mut m, \"ab\")";
    let run = |params: &str, ensures: &str, body: &str, main: &str, exit: i32| {
        let source = format!(
            "module m
             table T {{ a: u64 }}
             fn f({params}) -> u64 uses {{ T }} requires {{ Str.len(Str.trim(s)) == 2 }} ensures |r| {{ {ensures} }} {{ {body} 1 }}
             fn main() -> u64 uses {{ T }} {{ T.insert(5); {main} }}"
        );
        let (out, err) = cli(&source, &["run"], exit);
        (source, out + &err)
    };
    for (params, ensures, body, main) in [
        (
            "mut v: Vec<u64>, s: str",
            "v.len() == old(v.len()) + Str.len(Str.trim(s))",
            "v.push(1); v.push(2);",
            vec,
        ),
        (
            "mut m: Map<u64, u64>, s: str",
            "m.len() == Str.len(Str.trim(s)) && old(m.len()) == 1, m[1] == old(m[1]) + Str.len(Str.trim(s))",
            "m[1] = m[1] + Str.len(s); m[2] = 1;",
            map,
        ),
        (
            "mut v: Vec<u64>, s: str",
            "v.len() == 2 && old(v.len()) == 1 && old(v[0]) == 7 && v[0] == old(v[0]) + Str.len(Str.trim(s))",
            "v.push(1); v[0] = v[0] + Str.len(s);",
            vec,
        ),
        (
            "mut v: Vec<u64>, s: str",
            "v.len() == 2 && old(v.len()) == 1 && old(T[0].a) == 5 && T[0].a == old(T[0].a) + Str.len(Str.trim(s))",
            "T[0].a += Str.len(s); v.push(1);",
            vec,
        ),
    ] {
        let (source, out) = run(params, ensures, body, main, 0);
        assert!(out.trim_end().ends_with("=> 1"), "{source}\n{out}");
    }
    for (params, ensures, body, main) in [
        (
            "mut v: Vec<u64>, s: str",
            "old(v.len()) == Str.len(Str.trim(s))",
            "v.push(1);",
            vec,
        ),
        (
            "mut m: Map<u64, u64>, s: str",
            "old(m[1]) == Str.len(Str.trim(s))",
            "m[1] = 2;",
            map,
        ),
        (
            "mut b: StrBuf, s: str",
            "b.len() == old(b.len())",
            "b.push_str(s);",
            "let mut b = StrBuf.new(); f(mut b, \"ab\")",
        ),
    ] {
        let (source, out) = run(params, ensures, body, main, 1);
        assert!(out.contains("ensures violated: "), "{source}\n{out}");
    }
    let recursive = "module m
        fn f(mut v: Vec<u64>, s: str, n: u64) -> u64
            ensures |r| { n > 9 || old(v.len()) > 9 || (v.len() == old(v.len()) + n && Str.len(Str.trim(s)) == 2) }
            decreases { n }
        { if n > 0 { v.push(n); f(mut v, s, n - 1); } 1 }
        fn main() -> u64 { let mut v = [7]; f(mut v, \"ab\", 3) }";
    let (out, _) = cli(recursive, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 1"), "{out}");
}

/// What no proof follows is checked only by the interpreter.
#[test]
fn a_condition_reads_the_program_and_changes_nothing() {
    for (items, value) in [
        (
            "fn f(r: Vec<u64>, s: str) -> u64 ensures |n| { n + Str.len(Str.trim(s)) == old(r).len() + Str.len(Str.trim(s)) } { r.len() }
             fn main() -> u64 { f(Range.new(0, 5), \"ab\") }",
            "5",
        ),
        (
            "fn f(n: u64, s: str) -> u64 requires { Str.len(Str.trim(s)) > 0 && old(n) == n } ensures { old(n) == n } {
                 if n == 0 { 0 } else { f(n - 1, s) }
             }
             fn main() -> u64 { f(2, \"a\") }",
            "0",
        ),
        (
            "effect Rate { fn rate(x: u64) -> u64; }
             fn callee(y: u64) -> u64 uses { Rate } { Rate.rate(y) }
             fn f(mut a: u64, s: str) -> u64
                 ensures |r| { handle callee(r) with Rate { rate(x) => x + old(a) } == Str.len(Str.trim(s)) + 14 }
             { a = 99; 11 }
             fn main() -> u64 { let mut a: u64 = 5; f(mut a, \"ab\") }",
            "11",
        ),
        (
            "fn f(ch: Channel<u64>, s: str) -> u64 uses { Task } ensures { ch.len() + Str.len(Str.trim(s)) == old(ch).len() + 1 } { ch.recv() }
             fn main() -> u64 uses { Task } { let ch: Channel<u64> = Channel.new(); ch.send(42); f(ch, \"ab\") }",
            "42",
        ),
        (
            "fn f(mut v: Vec<u64>, s: str)
                 ensures { Str.len(Str.trim(s)) == 1 && Range.new(0, v.len()).all(|i| v[i] == old(v[i]) + 1) }
             { let mut i = 0; while i < v.len() { v[i] = v[i] + 1; i += 1; } }
             fn main() -> u64 { let mut v: Vec<u64> = [1, 2, 3]; f(mut v, \"a\"); v[2] }",
            "4",
        ),
        (
            "fn f(n: i64, s: str) -> i64 ensures |r| { Str.len(Str.trim(s)) == 0 || n <= 0 || r == n + old(f(n - 1, s)) } {
                 if n <= 0 { 0 } else { n + f(n - 1, s) }
             }
             fn main() -> i64 { f(6, \"a\") }",
            "21",
        ),
        (
            "fn f(v: Vec<u64>, s: str) ensures { Str.len(Str.trim(s)) == 1 && old(v).len() == [1, 2].len() } {}
             fn main() -> u64 uses { Mem } { let live = Mem.live_allocs(); f([1, 2], \"a\"); Mem.live_allocs() - live }",
            "0",
        ),
        (
            "fn main() -> u64 {
                 let mut i: u64 = 0;
                 while i < 3 invariant { if true { let i: u64 = 500; i == 500 } else { false } } { i += 1; }
                 i
             }",
            "3",
        ),
        (
            "fn main() -> u64 {
                 let mut i: u64 = 0;
                 while i < 3 invariant {
                     if true { let mut sum: i64 = 0; for k in -2..2 { sum += k; } sum == -2 } else { false }
                 } { i += 1; }
                 i
             }",
            "3",
        ),
        (
            "fn main() -> u64 {
                 let v: Vec<u64> = [1, 2, 3]; let mut i: u64 = 0;
                 while i < 1 invariant { v.map(|x| x > 1).count() == 3 } { i += 1; }
                 i
             }",
            "1",
        ),
        (
            "fn main() -> u64 { let mut x: f64 = 3.0; while x > 0.0 decreases { x } { x = x - 1.0; } 1 }",
            "1",
        ),
    ] {
        engines::runs(&format!("module m\n{items}"), &[&["run"]], value);
    }
    for (body, value) in [
        (
            "let i: u64 = 100;
             if true { let mut i: u64 = 0; while i < 3 invariant { i <= 3 } { i += 1; } }
             i",
            "100",
        ),
        (
            "let mut i: u64 = 0; while i < 4 invariant { [1, 2].len() == 2 } { i += 1; }
             Mem.live_allocs()",
            "0",
        ),
    ] {
        let source = format!("module m\nfn main() -> u64 uses {{ Mem }} {{ {body} }}");
        engines::runs(&source, engines::ALL, value);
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
          fn sum(n: u64) -> u64 requires { n < 100 } ensures |r| { n == 0 || r == n + sum(n - 1) } decreases { n } { if n == 0 { 0 } else { n + sum(n - 1) } }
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
                "struct Box<T> { v: T }\nfn g<T>(x: T, n: u64) -> u64 { g(new Box<T> { v: x }, n) }",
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
