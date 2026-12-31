//! `axiom test` gives the same verdicts with and without `--jit`.
#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use crate::support;

/// The names of the passed and of the failed tests, and the report.
fn verdicts(source: &str, args: &[&str], exit: i32) -> ([Vec<String>; 2], String) {
    let (out, _) = support::cli(source, args, exit);
    let names = |mark: &str| {
        out.lines()
            .filter_map(|line| line.trim_start().strip_prefix(mark)?.split('"').nth(1))
            .map(String::from)
            .collect()
    };
    ([names("✓ test"), names("✗ test")], out)
}

#[test]
fn the_jit_agrees_with_the_interpreter_on_every_test() {
    for (source, passed, failed) in [
        (
            r#"struct Pair { a: u64, b: u64 }
            enum Opt { Some { v: u64 }, None }
            test "struct" { assert_eq(new Pair { a: 1, b: 2 }, new Pair { a: 1, b: 999 }); }
            test "tuple" { assert_eq((1, 2), (1, 999)); }
            test "enum" { assert_eq(new Opt.Some { v: 1 }, new Opt.Some { v: 999 }); }
            test "same" { assert_eq(new Pair { a: 1, b: 2 }, new Pair { a: 1, b: 2 }); }"#,
            &["same"][..],
            &["struct", "tuple", "enum"][..],
        ),
        (
            r#"fn f() -> u64 { let x: f64 = 0.1; assert_eq(x + 0.2, 0.3); 42 }
            test "close" { assert_eq(f(), 42); }"#,
            &[],
            &["close"],
        ),
        (
            r#"test "json" { let doc = Json.parse("{\"a\": 1}"); assert_eq(doc.get_u64("a"), 999); }
            test "live" { assert_eq(Mem.live_allocs(), 0); }"#,
            &["live"],
            &["json"],
        ),
        // Each test counts memory from zero, also after a fault.
        (
            r#"test "arena" {
                arena {
                    let v = [10, 20, 30, 40];
                    assert_eq(Arena.freed_bytes(), 0);
                    assert(false);
                }
            }
            test "freed" { let v = [10, 20]; assert_eq(Mem.freed_allocs(), 0); let z = 0; let q = 1 / z; }
            test "again" { let v = [10, 20]; assert_eq(Mem.freed_allocs(), 0); assert_eq(Mem.live_allocs(), 1); }"#,
            &["again"],
            &["arena", "freed"],
        ),
        // `Io.exit` ends the test and not the runner.
        (
            r#"test "zero" { Io.exit(0); assert(false); }
            test "seven" { Io.exit(7); }
            test "fine" { assert_eq(1 + 1, 2); }"#,
            &["fine"],
            &["zero", "seven"],
        ),
        (
            r#"test "tensor" { let t = Tensor.fill(2, 2, 1.5); assert(t.sum() == 7.0); }
            test "live 1" { assert_eq(Mem.live_allocs(), 0); }
            test "kv" { let k = KvCache.new(4, 2); assert_eq(k.len(), 3); }
            test "live 2" { assert_eq(Mem.live_allocs(), 0); }
            test "gguf" { let mut g = Gguf.new(); g.add_tensor("w", Tensor.fill(2, 2, 1.0)); assert_eq(g.count(), 5); }
            test "live 3" { assert_eq(Mem.live_allocs(), 0); }"#,
            &["live 1", "live 2", "live 3"],
            &["tensor", "kv", "gguf"],
        ),
    ] {
        let source = format!("module suite\n{source}");
        for args in [&["test"][..], &["test", "--jit"]] {
            let (names, out) = verdicts(&source, args, 1);
            assert_eq!(names, [passed, failed], "{args:?}: {source}\n{out}");
            let native = out.matches("[JIT] ... ok").count();
            assert_eq!(
                native,
                if args.len() > 1 { passed.len() } else { 0 },
                "{out}"
            );
        }
    }
}

#[test]
fn a_fault_that_only_jit_code_has_fails_the_test() {
    // Native code holds all these vectors of 4 GiB at once, more than a process has addresses for. The
    // interpreter takes memory only for elements.
    let vectors: String = (0..32)
        .map(|n| format!("let v{n} = Vec.with_capacity(536_870_912); "))
        .collect();
    let lens: String = (0..32).map(|n| format!(" + v{n}.len()")).collect();
    let source = format!(
        r#"module capacity
        fn hold(n: u64) -> u64 {{
            {vectors}
            let more = if n == 0 {{ 0 }} else {{ hold(n - 1) }};
            more{lens}
        }}
        test "capacity" {{ assert_eq(hold(1100), 0); }}"#
    );
    verdicts(&source, &["test"], 0);
    let (names, out) = verdicts(&source, &["test", "--jit"], 1);
    assert_eq!(names, [vec![], vec!["capacity".to_string()]], "{out}");
    assert!(
        out.contains("only in JIT code: Vec allocation failed"),
        "{out}"
    );
}

#[test]
fn a_broken_precondition_fails_the_test_and_names_the_clause() {
    let source = r#"module entry
        type Port = u64 where self > 0;
        fn small(x: u64) -> u64 requires { x < 10 } { x * 2 }
        fn open(p: Port) -> u64 { p +% 1 }
        fn apply(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }
        test "good" { assert_eq(apply(small, 4) + apply(open, 4), 13); }
        test "direct" { small(20); }
        test "callee" { apply(small, 20); }
        test "type" { apply(open, 0); }"#;
    for args in [&["test"][..], &["test", "--jit"]] {
        let (names, out) = verdicts(source, args, 1);
        assert_eq!(
            names,
            [&["good"][..], &["direct", "callee", "type"]],
            "{args:?}: {out}"
        );
        for (clause, count) in [("(x < 10)", 2), ("(p > 0)", 1)] {
            let fault = format!("requires violated: {clause}");
            assert_eq!(out.matches(&fault).count(), count, "{args:?}: {out}");
        }
    }
}
