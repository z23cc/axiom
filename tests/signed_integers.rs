use axiom::smt::{verify_module, VerifyStatus};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug)]
enum Backend {
    Interpreter,
    Jit,
    Llvm,
}

use Backend::*;

fn run(source: &str, expected: i128, backends: &[Backend], printed: &[&str]) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "axiom-signed-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("main.ax"), format!("module m\n{source}\n")).unwrap();
    for backend in backends {
        let args: &[&str] = match backend {
            Interpreter => &["run", "main.ax"],
            Jit if !cfg!(all(target_os = "macos", target_arch = "aarch64")) => continue,
            Jit => &["run", "main.ax", "--jit"],
            Llvm if !Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
                && Command::new("clang")
                    .arg("--version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_err() =>
            {
                continue
            }
            Llvm => &[
                "build",
                "main.ax",
                "--target",
                "native",
                "-o",
                "./program",
                "--run",
            ],
        };
        // A concurrent Z3 worker can inherit a pipe writer on macOS and prevent EOF.
        let stdout = dir.join("stdout");
        let stderr = dir.join("stderr");
        let status = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .env("TMPDIR", &dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .status()
            .unwrap();
        let stdout = fs::read_to_string(stdout).unwrap();
        let stderr = fs::read_to_string(stderr).unwrap();
        assert!(
            status.success(),
            "{backend:?}: {source}\n{status}\nstdout: {stdout}\nstderr: {stderr}"
        );
        let marker = if matches!(backend, Llvm) {
            "[Axiom Native]"
        } else {
            "=>"
        };
        assert!(
            stdout.trim_end().ends_with(&format!("{marker} {expected}")),
            "{backend:?} expected {expected}: {source}\n{stdout}"
        );
        if matches!(backend, Jit) {
            assert!(stdout.contains("JIT"), "{stdout}");
        }
        for line in printed {
            assert!(stdout.lines().any(|s| s == *line), "{backend:?}: {stdout}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

fn check(source: &str, expected: i128) {
    run(source, expected, &[Interpreter, Jit], &[]);
}

fn check_all(source: &str, expected: i128) {
    run(source, expected, &[Interpreter, Jit, Llvm], &[]);
}

fn assert_claim(items: &str, result: &str, body: &str, claim: &str, expected: VerifyStatus) {
    let source = format!("{items}\nfn f() -> {result} ensures |r| {{ {claim} }} {{ {body} }}");
    assert_contract(&source, expected);
}

fn assert_contract(source: &str, expected: VerifyStatus) {
    let source = format!("module m\n{source}");
    let m = axiom::parser::parse_module(&source).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{source}: {:?}", check.diagnostics);
    let f = verify_module(&m)
        .into_iter()
        .find(|v| v.fn_name == "f")
        .unwrap();
    assert_eq!(f.status, expected, "{source}\n{f:?}");
}

#[test]
fn signed_arithmetic_and_type_propagation() {
    for (name, source, expected) in [
        ("let_wrap", "fn main() -> i64 { let x: i64 = 0; x -% 1 }", -1),
        ("let_wrap_cmp", "fn main() -> u64 { let x: i64 = 0; let y: i64 = x -% 1; if y > 3 { 1 } else { 0 } }", 0),
        ("let_direct", "fn main() -> u64 { let y: i64 = 0 -% 1; if y > 3 { 1 } else { 0 } }", 0),
        ("infer_let", "fn main() -> u64 { let x: i64 = 0; let y = x -% 1; if y > 3 { 1 } else { 0 } }", 0),
        ("param", "fn f(x: i64) -> u64 { if x -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(0) }", 0),
        ("ret", "fn g() -> i64 { 0 }\nfn main() -> u64 { if g() -% 1 > 3 { 1 } else { 0 } }", 0),
        ("ret_stmt", "fn g(c: bool) -> i64 { if c { return 0; } 5 }\nfn main() -> u64 { if g(true) -% 1 > 3 { 1 } else { 0 } }", 0),
        ("field", "struct P { a: i64 }\nfn main() -> u64 { let p = P { a: 0 }; if p.a -% 1 > 3 { 1 } else { 0 } }", 0),
        ("field_assign", "struct P { a: i64 }\nfn main() -> u64 { let mut p = P { a: 7 }; p.a = 0; if p.a -% 1 > 3 { 1 } else { 0 } }", 0),
        ("var_assign", "fn main() -> u64 { let mut x: i64 = 7; x = 0; if x -% 1 > 3 { 1 } else { 0 } }", 0),
        ("variant", "enum E { A { v: i64 }, B }\nfn main() -> u64 { let e = E.A { v: 0 }; match e { E.A(p) => if p.v -% 1 > 3 { 1 } else { 0 }, E.B => 9, } }", 0),
        ("sub_checked", "fn main() -> i64 { let x: i64 = 0; x - 1 }", -1),
        ("sub_assign", "fn main() -> i64 { let mut x: i64 = 0; x -= 1; x }", -1),
        ("mul", "fn main() -> i64 { let x: i64 = 3; let m: i64 = 0 - x; m * 2 }", -6),
        ("div_neg", "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 7; b / 2 }", -3),
        ("mod_neg", "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 7; b % 4 }", -3),
        ("shr_neg", "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 8; b >> 1 }", -4),
        ("shr_neg_cmp", "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b >> 1) < 0 { 1 } else { 0 } }", 1),
        ("shl_neg", "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 8; b << 1 }", -16),
        ("and_neg", "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; let m: i64 = 0 -% 1; if (b & m) < 0 { 1 } else { 0 } }", 1),
        ("or_neg", "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b | 1) < 0 { 1 } else { 0 } }", 1),
        ("xor_neg", "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b ^ 1) < 0 { 1 } else { 0 } }", 1),
        ("if_join", "fn f(c: bool, x: i64) -> u64 { let z = if c { 0 } else { x }; if z -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(true, 5) }", 0),
        ("if_join_typed", "fn f(c: bool, x: i64) -> u64 { let z: i64 = if c { 0 } else { x }; if z -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(true, 5) }", 0),
        ("neg_lit", "fn main() -> i64 { let x: i64 = -5; x -% 1 }", -6),
        ("unary_neg", "fn main() -> i64 { let x: i64 = 5; -x }", -5),
        ("wrap_mul", "fn main() -> u64 { let x: i64 = 0; let a: i64 = x - 3; if a *% 5 < 0 { 1 } else { 0 } }", 1),
        ("min_wrap", "fn main() -> u64 { let x: i64 = 9223372036854775807; if x +% 1 < 0 { 1 } else { 0 } }", 1),
        ("mut_param", "fn f(mut x: i64) { x = 0; }\nfn main() -> u64 { let mut y: i64 = 9; f(mut y); if y -% 1 > 3 { 1 } else { 0 } }", 0),
        ("nested_field", "struct Q { b: i64 }\nstruct P { q: Q }\nfn main() -> u64 { let p = P { q: Q { b: 0 } }; if p.q.b -% 1 > 3 { 1 } else { 0 } }", 0),
        ("map_f", "fn main() -> u64 { let a: u64 = 0; if a -% 1 > 3 { 1 } else { 0 } }", 1),
        ("alias", "type S = i64 where self >= 0;\nfn f(x: S) -> u64 { if x -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(0) }", 0),
        ("fail_shl_big", "fn main() -> u64 { let a: u64 = 1; a << 63 }", 9223372036854775808),
    ] {
        match name {
            "let_wrap" | "infer_let" | "min_wrap" | "shr_neg" => check_all(source, expected),
            _ => check(source, expected),
        }
    }
}

#[test]
fn power_of_two_division_and_remainder_preserve_signedness() {
    for (prefix, value) in [
        (
            "struct P { a: i64 } fn main() -> i64 { let p = P { a: -7 };",
            "p.a",
        ),
        ("fn g() -> i64 { -7 } fn main() -> i64 {", "g()"),
        (
            "fn main() -> i64 { let mut m: Map<u64, i64> = Map.new(); m.set(0, -7);",
            "m.get(0)",
        ),
        ("fn main() -> i64 { f(-7) } fn f(x: i64) -> i64 {", "x"),
        ("fn main() -> i64 { let x: i64 = -14;", "(x >> 1)"),
    ] {
        for op in ["/ 2", "% 4"] {
            let source = format!("{prefix} {value} {op} }}");
            if value == "(x >> 1)" {
                check_all(&source, -3);
            } else {
                check(&source, -3);
            }
        }
    }
    check(
        "fn main() -> u64 { let x: u64 = 18446744073709551609; x / 2 }",
        9223372036854775804,
    );
    check(
        "fn main() -> u64 { let x: u64 = 18446744073709551609; x % 4 }",
        1,
    );
}

#[test]
fn signed_container_values() {
    for source in [
        "fn main() -> u64 { let mut m: Map<u64, i64> = Map.new(); m.set(0, -7); if m.get(0) < 0 { 1 } else { 0 } }",
        "fn main() -> u64 { let m: Map<u64, i64> = Map.new(); let v = m.get(3); if v -% 1 < 0 { 1 } else { 0 } }",
        r#"fn main() -> u64 { let mut m: Map<str, i64> = Map<str, i64>.new(); m.set("key", 0); if m.get("key") -% 1 < 0 { 1 } else { 0 } }"#,
        "fn main() -> u64 { let ch: Channel<i64> = Channel.new(); ch.send(0); if ch.recv() -% 1 < 0 { 1 } else { 0 } }",
    ] {
        check(source, 1);
    }
}

#[test]
fn signed_container_reads_survive_reassignment_and_mut_calls() {
    for (source, expected) in [
        ("fn main() -> i64 { let mut m = Map<u64,i64>.new(); m.set(0, 0); let mut best = m.get(0); let mut i = 0; while i < 3 { let d: i64 = -5; if d < best { best = d; } i = i + 1; } best / 2 }", -2),
        ("fn main() -> i64 { let c = Channel<i64>.new(); c.send(0); let mut b = c.recv(); let d: i64 = -5; b = d; b / 2 }", -2),
        ("fn main() -> i64 { let mut m: Map<u64,i64> = Map.new(); m.set(0, 3); m = Map.new(); m.set(0, 0); let mut b = m.get(0); let d: i64 = -5; b = d; b / 2 }", -2),
        ("fn low(mut b: i64) { b = -5; }\nfn main() -> i64 { let mut m = Map<u64,i64>.new(); m.set(0, 0); let mut b = m.get(0); low(mut b); b / 2 }", -2),
        ("fn main() -> i64 { let mut m = Map<u64,i64>.new(); m.set(0, 0); m.get(0) - 1 }", -1),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn mixed_integer_operands_use_signed_arithmetic_and_comparison() {
    for (source, expected) in [
        (
            "fn main() -> i64 { let n: u64 = 0 -% 7; let d: i64 = 2; n / d }",
            -3,
        ),
        (
            "fn main() -> u64 { let n: u64 = 0 -% 7; let d: i64 = 2; if n < d { 1 } else { 0 } }",
            1,
        ),
        (
            "fn main() -> i64 { let n: u64 = 0 -% 7; let mut d: i64 = 2; d += n; d }",
            -5,
        ),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn joins_respect_generic_results_shadowing_and_returning_branches() {
    for (source, expected) in [
        ("fn id<T>(k: T) -> T { k }\nfn main() -> i64 { let mut n = if true { 0 } else { id(-1) }; n = -7; n / 2 }", -3),
        ("fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let g = |x| x; let n = if true { 0 } else { g(1) }; if n -% 1 > 0 { 1 } else { 0 } }", 1),
        ("fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let g: u64 = 5; let n = if true { 0 } else { g(1) }; if n -% 1 < 0 { 1 } else { 0 } }", 1),
        ("fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let n = if true { 0 } else { let g: u64 = 3; g(1) }; if n -% 1 < 0 { 1 } else { 0 } }", 1),
        ("fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let n = if true { 0 } else { let g = |x| x; g(1) }; if n -% 1 > 0 { 1 } else { 0 } }", 1),
        ("fn main() -> u64 { let n = if true { 0 } else { return 5; -1 }; if n -% 1 > 0 { 1 } else { 0 } }", 1),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn literal_field_reset_preserves_signed_subtraction() {
    let source = "struct S { a: i64 }
        fn f(z: i64) -> i64 { let mut s = S { a: z }; s.a = 0; s.a - 1 }
        fn main() -> i64 { f(5) }";
    check_all(source, -1);
}

#[test]
fn return_scope_in_handlers_workers_comptime_and_guards() {
    for (source, expected) in [
        ("effect Read { fn get(x: u64) -> u64; }\nfn f() -> u64 uses { Read } { Read.get(4) + 10 }\nfn main() -> u64 { let r = handle f() with Read { get(x) => if x > 3 { return 7; } else { 1 }, }; r + 100 }", 117),
        ("fn main() -> u64 { spawn { let x = if true { return 7; } else { 1 }; } 3 }", 3),
        ("fn main() -> u64 { par_for i in 0..2 { let x = if true { return 7; } else { 1 }; } 3 }", 3),
        ("fn main() -> u64 { comptime(if true { return 7; } else { 1 }) + 100 }", 107),
        ("fn main() -> u64 { parallel { let x = if true { return 7; } else { 1 }; } 3 }", 7),
        ("fn f(mut n: u64) -> u64 { match 1 { x if (if true { n = 5; return 7; } else { true }) => 8, _ => 9, } }\nfn main() -> u64 { let mut a = 1; let b = f(mut a); a * 100 + b }", 507),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn mixed_integer_joins_are_signed_in_either_order() {
    for expr in [
        "if c { a } else { b }",
        "if c { b } else { a }",
        "match c { true => a, false => b, }",
        "match c { true => b, false => a, }",
    ] {
        let signature = "fn f(c: bool, a: u64, b: i64) -> u64";
        let main = "fn main() -> u64 { f(true, 0, 0) + f(false, 0, 0) }";
        check(
            &format!("{signature} {{ let z = {expr}; if z -% 1 > 3 {{ 1 }} else {{ 0 }} }} {main}"),
            0,
        );
        let invalid = format!("module m\n{signature} {{ {expr} }} {main}");
        let m = axiom::parser::parse_module(&invalid).unwrap();
        let result = axiom::check::check_module(&m);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "RETURN_TYPE_MISMATCH" && d.symbol == "f"),
            "{invalid}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn signed_print_and_main_result() {
    run(
        "fn main() -> i64 uses { Console } { let x: i64 = -42; Console.print(x); x }",
        -42,
        &[Interpreter, Jit, Llvm],
        &["-42"],
    );
}

#[test]
fn comptime_preserves_signed_results() {
    for source in [
        "fn f() -> i64 { -7 } fn main() -> u64 { let x = comptime(f()); if x < 0 { 1 } else { 0 } }",
        "fn f() -> i64 { 2 } fn main() -> u64 { let x = comptime(f()); if x -% 3 < 0 { 1 } else { 0 } }",
    ] {
        check_all(source, 1);
    }
}

#[test]
fn signed_table_column_after_update_and_add_all() {
    // SoA tables require the LLVM backend for native execution.
    let source = "table T { x: i64 }
        fn main() -> u64 uses { T } {
            let k = T.insert(-3);
            T[k].x = T[k].x -% 2;
            T.add_all(x, 1);
            if T[k].x < 0 && T[k].x == -4 { 1 } else { 0 }
        }";
    run(source, 1, &[Interpreter, Llvm], &[]);
}

#[test]
fn signed_effect_parameter_and_result() {
    let source = "effect E { fn op(x: i64) -> i64; }
        fn main() -> u64 {
            let v = handle E.op(0) with E { op(x) => if x -% 1 < 0 { 0 } else { 2 } };
            if v -% 1 < 0 { 1 } else { 0 }
        }";
    check_all(source, 1);
}

#[test]
fn return_exits_the_enclosing_function_or_closure() {
    for (source, expected) in [
        ("fn main() -> u64 { let x = if true { return 9; } else { 2 }; x + 1 }", 9),
        ("fn main() -> u64 { let k = 1; let x = match k { 1 => if k > 0 { return 9; } else { 0 }, _ => 2, }; x + 1 }", 9),
        ("fn main() -> u64 { let k = 1; let x = if k > 0 { let y = if k == 1 { return 9; } else { 0 }; y + 3 } else { 2 }; x + 1 }", 9),
        ("fn main() -> u64 { let mut k = 0; while k < 5 { let x = if k == 2 { return 9; } else { 1 }; k += x; } 3 }", 9),
        ("fn main() -> u64 { let f = |x| if x > 0 { return 4; } else { 3 }; f(1) + 1 }", 5),
    ] {
        check(source, expected);
    }
}

#[test]
fn return_inside_a_contract_only_exits_the_contract() {
    for clause in ["requires", "ensures |r|"] {
        let source = format!(
            "fn g() -> bool {clause} {{ if true {{ return true; true }} else {{ true }} }} {{ true }}
             fn main() -> u64 {{ let b = g(); 10 }}"
        );
        run(&source, 10, &[Interpreter], &[]);
    }
}

#[test]
fn early_return_checks_the_postcondition_on_the_returned_value() {
    // This contract needs runtime verification because SMT cannot translate the inner return.
    let source = "fn f(c: bool) -> u64 ensures |r| { r == 9 } {
            let x = if c { return 9; } else { 8 };
            x + 1
        }
        fn main() -> u64 { f(true) }";
    run(source, 9, &[Interpreter], &[]);
}

#[test]
fn signed_ssa_constants_and_loop_values() {
    for (source, expected) in [
        ("fn main() -> u64 { let x: i64 = 0; if x -% 1 > 3 { 1 } else { 0 } }", 0),
        ("fn f(x: i64) -> u64 { let y = x - x; if y -% 1 > 3 { 1 } else { 0 } } fn main() -> u64 { f(4) }", 0),
        ("fn f(x: i64) -> u64 { let y = x * 0; if y -% 1 > 3 { 1 } else { 0 } } fn main() -> u64 { f(4) }", 0),
        ("fn main() -> u64 { let mut x: i64 = 3; for i in 0..4 { x = x -% 1; } if x < 0 { 1 } else { 0 } }", 1),
        ("fn main() -> i64 { let x: i64 = -7; x >> 1 }", -4),
    ] {
        check(source, expected);
    }
}

#[test]
fn smt_proves_machine_integer_arithmetic() {
    for (ty, body, false_claim, true_claim) in [
        ("i64", "let x: i64 = 0; x -% 1", "r > 0", "r == -1"),
        ("i64", "let x: i64 = -7; x / 2", "r == -4", "r == -3"),
        ("i64", "let x: i64 = -7; x % 4", "r >= 0", "r == -3"),
        ("i64", "let x: i64 = -7; x >> 1", "r == -3", "r == -4"),
        ("i64", "let x: i64 = -7; x *% 3", "r > 0", "r == -21"),
        (
            "u64",
            "let x: u64 = 1152921504606846976; x << 5",
            "r > 0",
            "r == 0",
        ),
        (
            "i64",
            "let n: u64 = 9223372036854775808; let x: i64 = n; x",
            "r > 0",
            "r < 0",
        ),
    ] {
        assert_claim("", ty, body, false_claim, VerifyStatus::ProofFailed);
        assert_claim("", ty, body, true_claim, VerifyStatus::Proven);
    }
}

#[test]
fn smt_preserves_signedness_across_bindings_calls_and_joins() {
    for (items, body) in [
        ("struct P { a: i64 }", "let p = P { a: 0 }; p.a -% 1"),
        ("", "let mut x: i64 = -1; x = 0; x -% 1"),
        ("fn g(x: i64) -> i64 { x -% 1 }", "g(0)"),
        ("fn g() -> i64 { 0 }", "g() -% 1"),
        ("type T = i64 where self >= -40;", "let x: T = 0; x -% 1"),
        (
            "",
            "let x: i64 = 0; let y = if x == 0 { 0 } else { x }; y -% 1",
        ),
        (
            "",
            "let x: i64 = 0; let y = if x != 0 { x } else { 0 }; y -% 1",
        ),
    ] {
        assert_claim(items, "i64", body, "r > 0", VerifyStatus::ProofFailed);
        assert_claim(items, "i64", body, "r == -1", VerifyStatus::Proven);
    }
}

#[test]
fn smt_does_not_assume_signed_reads_are_nonnegative() {
    for (items, result, body) in [
        (
            "",
            "i64",
            "let mut m: Map<u64, i64> = Map<u64, i64>.new(); m.set(1, -5); m.get(1)",
        ),
        (
            "struct P { a: i64 }
          trait D { fn delta(self: P) -> i64; }
          impl D for P { fn delta(self: P) -> i64 { self.a } }",
            "i64",
            "let p = P { a: -5 }; p.delta()",
        ),
        (
            "effect E { fn read() -> i64; }",
            "i64 uses { E }",
            "E.read()",
        ),
    ] {
        assert_claim(items, result, body, "r >= 0", VerifyStatus::ProofFailed);
    }
}

#[test]
fn smt_falls_back_for_return_inside_if_expression() {
    let body = "let c: u64 = 1; let y = if c == 1 { return 7; 2 } else { 3 }; y";
    for claim in ["r == 2", "r == 7"] {
        assert_claim("", "u64", body, claim, VerifyStatus::FallbackSim);
    }
}

#[test]
fn smt_proves_signed_loop_exit_from_invariant() {
    let body = "let mut x: i64 = 3;
        while x > -1 invariant { x >= -1 } decreases x + 1 { x = x - 1; }";
    for exit in ["x", "return x;"] {
        let source = format!("{body} {exit}");
        assert_claim("", "i64", &source, "r >= 0", VerifyStatus::ProofFailed);
        assert_claim("", "i64", &source, "r == -1", VerifyStatus::Proven);
    }
}

#[test]
fn smt_rejects_claims_invalidated_by_signed_overflow() {
    for source in [
        "fn f(x: i64) -> bool ensures |r| { r } { x + 1 > x }",
        "fn f(x: i64) -> bool ensures |r| { r } { x - 1 < x }",
        "fn f(x: i64) -> bool ensures |r| { r } { let mut y = x; y += 1; y > x }",
        "fn f(x: i64) -> bool ensures |r| { r } { if x < 0 { -x > 0 } else { true } }",
        "fn f(x: i64) -> bool ensures |r| { r } { if x < -5 { x / -1 > 0 } else { true } }",
        "fn f(x: u64) -> bool ensures |r| { r } { -x <= 0 }",
        "fn inc(x: i64) -> i64 ensures |r| { r == x + 1 } { x + 1 }
         fn f(x: i64) -> bool requires { x >= 0 } decreases inc(x) ensures |r| { r } {
             x != 9223372036854775807
         }",
        "fn ng(x: i64) -> i64 ensures |r| { r == -x } { -x }
         fn f(n: u64) -> u64 ensures |r| { r == 42 } {
             let m: i64 = -9223372036854775807;
             let a = ng(m - 1);
             n - 5
         }
         fn main() -> u64 { let mut v = Vec.new(); v.push(3); f(v.get(0)) }",
    ] {
        assert_contract(source, VerifyStatus::ProofFailed);
    }
}

#[test]
fn smt_proves_valid_claims_at_signed_boundaries() {
    for source in [
        "fn f(x: i64) -> i64 ensures |r| { r == x + 1 } { x + 1 }",
        "fn f() -> i64 ensures |r| { r == -9223372036854775808 } { -9223372036854775807 - 1 }",
    ] {
        assert_contract(source, VerifyStatus::Proven);
    }
}
