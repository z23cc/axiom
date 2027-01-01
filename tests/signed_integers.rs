use crate::engines::no_check;
use axiom::smt::{VerifyStatus, verify_module};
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
    run_expect(source, Ok(expected), backends, printed);
}

fn run_expect(source: &str, expected: Result<i128, &str>, backends: &[Backend], printed: &[&str]) {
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
                continue;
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
        let expected = match expected {
            Ok(value) => value,
            Err(message) => {
                assert!(
                    status.code().is_some_and(|code| code != 0)
                        && (stdout.contains(message) || stderr.contains(message)),
                    "{backend:?}: {source}\n{status}\nstdout: {stdout}\nstderr: {stderr}"
                );
                continue;
            }
        };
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

fn generic_variants(source: &str) -> [String; 2] {
    [
        source.to_owned(),
        format!("struct Zz<T> {{ zz: T }}\n{source}"),
    ]
}

#[test]
fn generic_arguments_from_branches_and_patterns() {
    for (program, expected) in [
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n = if false { 0 } else { -7 }; half(n) }",
            -3,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n = match 3 { 1 => 0, _ => -7 }; half(n) }",
            -3,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; match n { 0 => 0, let y => half(y) } }",
            -3,
        ),
        (
            "enum E { A { v: i64 }, B { w: i64 } }\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let e = new E.A { v: -7 }; match e { E.A as q => half(q.v), E.B as q => q.w } }",
            -3,
        ),
    ] {
        for source in generic_variants(program) {
            check_all(&source, expected);
        }
    }
}

#[test]
fn generic_arguments_from_fields_and_methods() {
    for (program, expected) in [
        (
            "struct S { a: i64 }\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let s = new S { a: -7 }; half(s.a) }",
            -3,
        ),
        (
            "struct P<A, B> { a: A, b: B }\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let p = new P<i64, u64> { a: -7, b: 1 }; half(p.a) }",
            -3,
        ),
        (
            "struct P { a: i64 }\ntrait D { fn delta(self) -> i64; }\nimpl D for P { fn delta(self) -> i64 { self.a } }\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let p = new P { a: -7 }; half(p.delta()) }",
            -3,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let mut m = Map<u64, i64>.new(); m[1] = -7; half(m.get_or(1, 0)) }",
            -3,
        ),
    ] {
        for source in generic_variants(program) {
            check_all(&source, expected);
        }
    }
}

#[test]
fn generic_calls_keep_signed_arithmetic() {
    for (program, expected) in [
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn q<T>(a: T) -> T { half(half(a)) }\nfn main() -> i64 { let n = if false { 0 } else { -7 }; q(n) }",
            -1,
        ),
        (
            "fn halve<T>(mut a: T) { a /= 2; }\nfn main() -> i64 { let mut n = if false { 0 } else { -7 }; halve(mut n); n }",
            -3,
        ),
        (
            "fn neg<T>(a: T) -> u64 { if a < 0 { 1 } else { 0 } }\nfn main() -> u64 { let n = if false { 0 } else { -7 }; neg(n) }",
            1,
        ),
        (
            "fn r<T>(a: T) -> T { a % 4 }\nfn main() -> i64 { let n = if false { 0 } else { -7 }; r(n) }",
            -3,
        ),
    ] {
        for source in generic_variants(program) {
            check_all(&source, expected);
        }
    }
}

#[test]
fn generic_calls_in_nested_expressions_and_blocks() {
    for (program, expected) in [
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { comptime(half(-7)) }",
            -3,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; match n { let y if half(y) == -3 => -3, _ => 0 } }",
            -3,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> u64 { let mut v: Vec<u64> = []; v.push(8); let mut r = 0; for x in v { r = half(x); } r }",
            4,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; let mut r: i64 = 0; arena { r = half(n); } r }",
            -3,
        ),
        (
            "effect Read { fn get(x: u64) -> i64; }\nfn half<T>(a: T) -> T { a / 2 }\nfn f() -> i64 uses { Read } { half(Read.get(4)) }\nfn main() -> i64 { handle f() with Read { get(x) => half(-14), } }",
            -3,
        ),
    ] {
        for source in generic_variants(program) {
            check_all(&source, expected);
        }
    }
}

#[test]
fn refinement_aliases_lower_through_generics_and_containers() {
    for (program, expected) in [
        (
            "type Age = i64 where self >= -100;\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let x: Age = -7; half(x + 0) }",
            -3,
        ),
        (
            "type Age = i64 where self >= -100;\ntype S = Age where self >= -50;\nfn main() -> i64 { let x: S = -7; x / 2 }",
            -3,
        ),
        (
            "type Age = i64 where self >= -100;\ntype S = Age where self >= -50;\nfn main() -> S { -7 }",
            -7,
        ),
        (
            "type Age = i64 where self >= -100;\ntype S = Age where self >= -50;\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let x: S = -7; half(x) }",
            -3,
        ),
        (
            "type Age = i64 where self >= -100;\nfn main() -> i64 { let mut m = Map<u64, Age>.new(); m[1] = -7; m.get_or(1, 0) / 2 }",
            -3,
        ),
        (
            "type Age = i64 where self >= -100;\ntype S = Age where self >= -50;\nstruct P<T> { a: T }\nfn main() -> i64 { let p = new P<S> { a: -7 }; p.a / 2 }",
            -3,
        ),
    ] {
        for source in generic_variants(program) {
            check_all(&source, expected);
        }
    }
}

#[test]
fn generic_argument_from_a_table_column() {
    let program = "table T { bal: i64 }\nfn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 uses { T } { let k = T.insert(-7); half(T[k].bal) }";
    for source in generic_variants(program) {
        run(&source, -3, &[Interpreter, Llvm], &[]);
    }
}

#[test]
fn generic_calls_with_closures_use_the_types_of_the_arguments() {
    let known = "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; let f = |x| I64.from_bits(x) + n; half(f(0)) }";
    for source in generic_variants(known) {
        check_all(&source, -3);
    }

    for (same_name, expected) in [
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; let half = |x| I64.from_bits(x) + n; half(1) }",
            -6,
        ),
        (
            "fn half<T>(a: T) -> T { a / 2 }\nfn f(half: i64) -> i64 { m::half(half) }\nfn main() -> i64 { f(-7) }",
            -3,
        ),
    ] {
        for source in generic_variants(same_name) {
            check_all(&source, expected);
        }
    }

    let inside = "fn half<T>(a: T) -> T { a / 2 }\nfn main() -> i64 { let n: i64 = -7; let f = |x| half(n); f(0) }";
    for source in generic_variants(inside) {
        check_all(&source, -3);
    }
}

#[test]
fn generic_vector_return_requires_ownership_transfer() {
    let borrowed = "fn id<T>(x: T) -> T { x }
        fn main() -> u64 { let mut v: Vec<u64> = []; v.push(7); let w = id(v); v[0] }";
    run_expect(
        borrowed,
        Err("MVS_BORROW_ESCAPE_RETURN"),
        &[Interpreter, Jit, Llvm],
        &[],
    );

    let owned = "fn id<T>(take x: T) -> T { x }
        fn main() -> u64 {
            let mut s: u64 = 0;
            for i in 0..1000 { let mut v: Vec<u64> = []; v.push(i); let w = id(take v); s += w[0]; }
            s
        }";
    check_all(owned, 499500);
}

#[test]
fn native_backends_reject_unbounded_generic_specialization() {
    let source = "fn rec<T>(x: T, n: u64) -> u64 { if n == 0 { 1 } else { rec(taint(x), n - 1) } }
        fn main() -> u64 { rec(7, 2) }";
    run(source, 1, &[Interpreter], &[]);
    run_expect(source, Err("unknown fn 'rec'"), &[Jit, Llvm], &[]);
}

#[test]
fn generic_type_arguments_use_alias_targets() {
    for (source, expected) in [
        (
            "enum Opt<T> { Some { v: T }, None }
          type UserId = u64;
          struct User { id: UserId }
          fn some<T>(x: T) -> Opt<T> { new Opt<T>.Some { v: x } }
          fn find(u: User) -> Opt<u64> { some(u.id) }
          fn main() -> u64 { match find(new User { id: 7 }) { Opt<u64>.Some as s => s.v, _ => 0 } }",
            7,
        ),
        (
            "struct Zz<T> { zz: T }
          type UserId = u64;
          fn f(b: Zz<UserId>) -> u64 { b.zz }
          fn main() -> u64 { f(new Zz<u64> { zz: 5 }) }",
            5,
        ),
        (
            "struct Zz<T> { zz: T }
          type Small = u64 where self < 10;
          struct User { id: Small }
          fn add<T>(a: T, b: u64) -> T { a + b }
          fn main() -> u64 { let u = new User { id: 7 }; let r = add(u.id, 90); r }",
            97,
        ),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn channel_receive_returns_a_struct_by_value() {
    for mk in [
        "fn mk(x: Q) -> Q uses { Task } { let v = Channel<Q>.new(); v.send(x); v.recv() }",
        "fn mk(x: Q) -> Q uses { Task } { let v = Channel<Q>.new(); v.send(x); v.recv() }",
        "fn mk<T>(x: T) -> T uses { Task } { let v = Channel<T>.new(); v.send(x); v.recv() }",
    ] {
        let source = format!(
            "struct Q {{ b: i64, c: u64 }}\n{mk}\nfn main() -> i64 uses {{ Task }} {{ let q = mk(new Q {{ b: -4, c: 2 }}); q.b / 2 }}"
        );
        check_all(&source, -2);
    }
}

#[test]
fn generic_call_with_explicit_self_preserves_signed_result() {
    let source = "struct P { a: i64 }
        fn half<T>(a: T) -> T { a / 2 }
        fn pick<T>(self: P, x: T) -> T { x }
        fn main() -> i64 { let p = new P { a: -7 }; let z = if false { 0 } else { p.a }; half(pick(p, z)) }";
    check_all(source, -3);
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
        (
            "let_wrap",
            "fn main() -> i64 { let x: i64 = 0; x -% 1 }",
            -1,
        ),
        (
            "let_wrap_cmp",
            "fn main() -> u64 { let x: i64 = 0; let y: i64 = x -% 1; if y > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "let_direct",
            "fn main() -> u64 { let y: i64 = 0 -% 1; if y > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "infer_let",
            "fn main() -> u64 { let x: i64 = 0; let y = x -% 1; if y > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "param",
            "fn f(x: i64) -> u64 { if x -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(0) }",
            0,
        ),
        (
            "ret",
            "fn g() -> i64 { 0 }\nfn main() -> u64 { if g() -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "ret_stmt",
            "fn g(c: bool) -> i64 { if c { return 0; } 5 }\nfn main() -> u64 { if g(true) -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "field",
            "struct P { a: i64 }\nfn main() -> u64 { let p = new P { a: 0 }; if p.a -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "field_assign",
            "struct P { a: i64 }\nfn main() -> u64 { let mut p = new P { a: 7 }; p.a = 0; if p.a -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "var_assign",
            "fn main() -> u64 { let mut x: i64 = 7; x = 0; if x -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "variant",
            "enum E { A { v: i64 }, B }\nfn main() -> u64 { let e = new E.A { v: 0 }; match e { E.A as p => if p.v -% 1 > 3 { 1 } else { 0 }, E.B => 9, } }",
            0,
        ),
        (
            "sub_checked",
            "fn main() -> i64 { let x: i64 = 0; x - 1 }",
            -1,
        ),
        (
            "sub_assign",
            "fn main() -> i64 { let mut x: i64 = 0; x -= 1; x }",
            -1,
        ),
        (
            "mul",
            "fn main() -> i64 { let x: i64 = 3; let m: i64 = 0 - x; m * 2 }",
            -6,
        ),
        (
            "div_neg",
            "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 7; b / 2 }",
            -3,
        ),
        (
            "mod_neg",
            "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 7; b % 4 }",
            -3,
        ),
        (
            "shr_neg",
            "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 8; b >> 1 }",
            -4,
        ),
        (
            "shr_neg_cmp",
            "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b >> 1) < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "shl_neg",
            "fn main() -> i64 { let a: i64 = 0; let b: i64 = a - 8; b << 1 }",
            -16,
        ),
        (
            "and_neg",
            "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; let m: i64 = 0 -% 1; if (b & m) < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "or_neg",
            "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b | 1) < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "xor_neg",
            "fn main() -> u64 { let a: i64 = 0; let b: i64 = a - 8; if (b ^ 1) < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "if_join",
            "fn f(c: bool, x: i64) -> u64 { let z = if c { 0 } else { x }; if z -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(true, 5) }",
            0,
        ),
        (
            "if_join_typed",
            "fn f(c: bool, x: i64) -> u64 { let z: i64 = if c { 0 } else { x }; if z -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(true, 5) }",
            0,
        ),
        (
            "neg_lit",
            "fn main() -> i64 { let x: i64 = -5; x -% 1 }",
            -6,
        ),
        ("unary_neg", "fn main() -> i64 { let x: i64 = 5; -x }", -5),
        (
            "wrap_mul",
            "fn main() -> u64 { let x: i64 = 0; let a: i64 = x - 3; if a *% 5 < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "min_wrap",
            "fn main() -> u64 { let x: i64 = 9223372036854775807; if x +% 1 < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "mut_param",
            "fn f(mut x: i64) { x = 0; }\nfn main() -> u64 { let mut y: i64 = 9; f(mut y); if y -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "nested_field",
            "struct Q { b: i64 }\nstruct P { q: Q }\nfn main() -> u64 { let p = new P { q: new Q { b: 0 } }; if p.q.b -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "map_f",
            "fn main() -> u64 { let a: u64 = 0; if a -% 1 > 3 { 1 } else { 0 } }",
            1,
        ),
        (
            "alias",
            "type S = i64 where self >= 0;\nfn f(x: S) -> u64 { if x -% 1 > 3 { 1 } else { 0 } }\nfn main() -> u64 { f(0) }",
            0,
        ),
        (
            "fail_shl_big",
            "fn main() -> u64 { let a: u64 = 1; a << 63 }",
            9223372036854775808,
        ),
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
            "struct P { a: i64 } fn main() -> i64 { let p = new P { a: -7 };",
            "p.a",
        ),
        ("fn g() -> i64 { -7 } fn main() -> i64 {", "g()"),
        (
            "fn main() -> i64 { let mut m: Map<u64, i64> = Map<u64, i64>.new(); m[0] = -7;",
            "m.get_or(0, 0)",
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
        "fn main() -> u64 { let mut m: Map<u64, i64> = Map<u64, i64>.new(); m[0] = -7; if m.get_or(0, 0) < 0 { 1 } else { 0 } }",
        "fn main() -> u64 { let m: Map<u64, i64> = Map<u64, i64>.new(); let v = m.get_or(3, 0); if v -% 1 < 0 { 1 } else { 0 } }",
        r#"fn main() -> u64 { let mut m: Map<str, i64> = Map<str, i64>.new(); m["key"] = 0; if m.get_or("key", 0) -% 1 < 0 { 1 } else { 0 } }"#,
        "fn main() -> u64 uses { Task } { let ch: Channel<i64> = Channel.new(); ch.send(0); if ch.recv() -% 1 < 0 { 1 } else { 0 } }",
        "fn main() -> u64 { let w: Vec<i64> = [-4, -5]; if w[0] < 0 && w[0] / 2 == -2 { 1 } else { 0 } }",
        "fn below(w: Vec<i64>) -> u64 { let mut n = 0; for x in w { if x < 0 { n += 1; } } n }\nfn main() -> u64 { below([-4, 5]) }",
        "fn make() -> Vec<i64> { [-4, 5] }\nfn main() -> u64 { let w = make(); if w[0] / 2 == -2 { 1 } else { 0 } }",
        "struct B { w: Vec<i64> }\nfn main() -> u64 { let b = new B { w: [-4, 5] }; if b.w[0] < 0 { 1 } else { 0 } }",
    ] {
        check(source, 1);
    }
}

/// The elements are `i64` where the program gives 3, and `u64` where it gives 0.
fn check_vec_element_sign(setup: &str, expected: i128) {
    let program = |half: &str| {
        format!(
            "fn main() -> u64 {{
                {setup}
                let negative = if v[0] < 0 {{ 1 }} else {{ 0 }};
                let signed_division = if {half} == -4 {{ 2 }} else {{ 0 }};
                negative + signed_division
            }}"
        )
    };
    let half = "v[0] / 2";
    if expected == 0 {
        let source = format!("module m\n{}", program(half));
        no_check(&source, "SIGN_MISMATCH", "`(v[0] / 2)` has the type u64");
        check_all(&program(&format!("I64.from_bits({half})")), expected);
    } else {
        check_all(&program(half), expected);
    }
}

#[test]
fn signed_vec_literal_infers_i64() {
    check_vec_element_sign("let v = [-8];", 3);
}

#[test]
fn signed_vec_push_infers_i64() {
    check_vec_element_sign("let x: i64 = -8; let mut v: Vec<i64> = []; v.push(x);", 3);
}

#[test]
fn signed_vec_push_infers_i64_declared_after_construction() {
    check_vec_element_sign("let mut v: Vec<i64> = []; let x: i64 = -8; v.push(x);", 3);
}

#[test]
fn signed_vec_push_preserves_explicit_u64_constructor() {
    check_vec_element_sign(
        "let mut v: Vec<u64> = []; let x: i64 = -8; v.push(U64.from_bits(x));",
        0,
    );
}

#[test]
fn signed_vec_explicit_annotations_control_element_sign() {
    for (ty, value, pushed, expected) in [
        ("i64", "-8", "x", 3),
        ("u64", "U64.from_bits(-8)", "U64.from_bits(x)", 0),
    ] {
        check_vec_element_sign(&format!("let v: Vec<{ty}> = [{value}];"), expected);
        check_vec_element_sign(
            &format!("let x: i64 = -8; let mut v: Vec<{ty}> = []; v.push({pushed});"),
            expected,
        );
    }
}

#[test]
fn signed_container_reads_survive_reassignment_and_mut_calls() {
    for (source, expected) in [
        (
            "fn main() -> i64 { let mut m = Map<u64,i64>.new(); m[0] = 0; let mut best = m.get_or(0, 0); let mut i = 0; while i < 3 { let d: i64 = -5; if d < best { best = d; } i += 1; } best / 2 }",
            -2,
        ),
        (
            "fn main() -> i64 uses { Task } { let c = Channel<i64>.new(); c.send(0); let mut b = c.recv(); let d: i64 = -5; b = d; b / 2 }",
            -2,
        ),
        (
            "fn main() -> i64 { let mut m: Map<u64,i64> = Map<u64, i64>.new(); m[0] = 3; m = Map<u64, i64>.new(); m[0] = 0; let mut b = m.get_or(0, 0); let d: i64 = -5; b = d; b / 2 }",
            -2,
        ),
        (
            "fn low(mut b: i64) { b = -5; }\nfn main() -> i64 { let mut m = Map<u64,i64>.new(); m[0] = 0; let mut b = m.get_or(0, 0); low(mut b); b / 2 }",
            -2,
        ),
        (
            "fn main() -> i64 { let mut m = Map<u64,i64>.new(); m[0] = 0; m.get_or(0, 0) - 1 }",
            -1,
        ),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn mixed_integer_operands_need_a_conversion_to_signed() {
    for (source, expected) in [
        (
            "fn main() -> i64 { let n: u64 = 0 -% 7; let d: i64 = 2; N / d }",
            -3,
        ),
        (
            "fn main() -> u64 { let n: u64 = 0 -% 7; let d: i64 = 2; if N < d { 1 } else { 0 } }",
            1,
        ),
        (
            "fn main() -> i64 { let n: u64 = 0 -% 7; let mut d: i64 = 2; d += N; d }",
            -5,
        ),
    ] {
        needs_from_bits(source, 'N', "n");
        check_all(&source.replace('N', "I64.from_bits(n)"), expected);
    }
}

/// The program with the `u64` variable `name` for `place` is refused.
fn needs_from_bits(source: &str, place: char, name: &str) {
    let source = format!("module m\n{}", source.replace(place, name));
    let words = format!("`{name}` has the type u64, and this place needs i64");
    no_check(&source, "SIGN_MISMATCH", &words);
}

#[test]
fn joins_respect_generic_results_shadowing_and_returning_branches() {
    for (source, expected) in [
        (
            "fn id<T>(k: T) -> T { k }\nfn main() -> i64 { let mut n = if true { 0 } else { id(-1) }; n = -7; n / 2 }",
            -3,
        ),
        (
            "fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let g = |x| x; let n = if true { 0 } else { g(1) }; if n -% 1 > 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let g: u64 = 5; let n = if true { 0 } else { m::g(1) }; if n -% 1 < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let n = if true { 0 } else { let g: u64 = 3; m::g(1) }; if n -% 1 < 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "fn g(x: u64) -> i64 { -1 }\nfn main() -> u64 { let n = if true { 0 } else { let g = |x| x; g(1) }; if n -% 1 > 0 { 1 } else { 0 } }",
            1,
        ),
        (
            "fn main() -> u64 { let n = if true { 0 } else { return 5; -1 }; if n -% 1 > 0 { 1 } else { 0 } }",
            1,
        ),
    ] {
        check_all(source, expected);
    }
}

#[test]
fn literal_field_reset_preserves_signed_subtraction() {
    let source = "struct S { a: i64 }
        fn f(z: i64) -> i64 { let mut s = new S { a: z }; s.a = 0; s.a - 1 }
        fn main() -> i64 { f(5) }";
    check_all(source, -1);
}

#[test]
fn return_scope_in_handlers_workers_comptime_and_guards() {
    for (source, expected) in [
        (
            "effect Read { fn get(x: u64) -> u64; }\nfn f() -> u64 uses { Read } { Read.get(4) + 10 }\nfn main() -> u64 { let r = handle f() with Read { get(x) => if x > 3 { return 7; } else { 1 }, }; r + 100 }",
            117,
        ),
        (
            "fn main() -> u64 uses { Task } { spawn { let x = if true { return 7; } else { 1 }; } 3 }",
            3,
        ),
        (
            "fn main() -> u64 uses { Task } { par_for i in 0..2 { let x = if true { return; } else { 1 }; } 3 }",
            3,
        ),
        (
            "fn main() -> u64 { comptime(if true { return 7; } else { 1 }) + 100 }",
            107,
        ),
        (
            "fn main() -> u64 uses { Task } { parallel { let x = if true { return 7; } else { 1 }; } 3 }",
            7,
        ),
        (
            "fn f(mut n: u64) -> u64 { match 1 { let x if (if true { n = 5; return 7; } else { true }) => 8, _ => 9, } }\nfn main() -> u64 { let mut a = 1; let b = f(mut a); a * 100 + b }",
            507,
        ),
    ] {
        check_all(source, expected);
    }
}

/// The native engines do not compile these programs yet.
#[test]
fn a_handler_sees_the_variables_and_handlers_around_it() {
    for (items, expected) in [
        (
            "fn f(k: u64) -> u64 uses { Rate } { Rate.rate(1) }\nfn main() -> u64 { let k: u64 = 5; handle f(100) with Rate { rate(x) => x + k } }",
            6,
        ),
        (
            "fn f() -> u64 uses { Rate } { Rate.rate(1) }\nfn main() -> u64 { let k: u64 = 5; handle f() with Rate { rate(x) => x + k } }",
            6,
        ),
        (
            "fn f() -> u64 uses { Rate } { let k: u64 = 5; Rate.rate(1) + k - k }\nfn main() -> u64 { let k: u64 = 100; handle f() with Rate { rate(x) => x + k } }",
            101,
        ),
        (
            "fn f() -> u64 uses { Rate } { Rate.rate(1) }\nfn twice() -> u64 uses { Rate } { handle f() with Rate { rate(x) => Rate.rate(x + 1) * 2 } }\nfn main() -> u64 { handle twice() with Rate { rate(x) => x + 200 } }",
            404,
        ),
    ] {
        let source = format!("effect Rate {{ fn rate(x: u64) -> u64; }}\n{items}");
        run(&source, expected, &[Interpreter], &[]);
    }
}

#[test]
fn mixed_integer_joins_are_signed_in_either_order() {
    for expr in [
        "if c { A } else { b }",
        "if c { b } else { A }",
        "match a { 0 => A, _ => b, }",
        "match a { 1 => b, _ => A, }",
    ] {
        let signature = "fn f(c: bool, a: u64, b: i64) -> u64";
        let main = "fn main() -> u64 { f(true, 0, 0) + f(false, 0, 0) }";
        let source =
            format!("{signature} {{ let z = {expr}; if z -% 1 > 3 {{ 1 }} else {{ 0 }} }} {main}");
        needs_from_bits(&source, 'A', "a");
        check(&source.replace('A', "I64.from_bits(a)"), 0);
        let expr = expr.replace('A', "I64.from_bits(a)");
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
            T[k].x -%= 2;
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
        (
            "fn main() -> u64 { let x = if true { return 9; } else { 2 }; x + 1 }",
            9,
        ),
        (
            "fn main() -> u64 { let k = 1; let x = match k { 1 => if k > 0 { return 9; } else { 0 }, _ => 2, }; x + 1 }",
            9,
        ),
        (
            "fn main() -> u64 { let k = 1; let x = if k > 0 { let y = if k == 1 { return 9; } else { 0 }; y + 3 } else { 2 }; x + 1 }",
            9,
        ),
        (
            "fn main() -> u64 { let mut k = 0; while k < 5 { let x = if k == 2 { return 9; } else { 1 }; k += x; } 3 }",
            9,
        ),
        (
            "fn main() -> u64 { let f = |x| if x > 0 { return 4; } else { 3 }; f(1) + 1 }",
            5,
        ),
    ] {
        check(source, expected);
    }
}

#[test]
fn a_contract_has_no_return() {
    for clause in ["requires", "ensures |r|"] {
        let source = format!(
            "module m
             fn g() -> bool {clause} {{ if true {{ return true; true }} else {{ true }} }} {{ true }}"
        );
        let module = axiom::parser::parse_module(&source).unwrap();
        let found = axiom::check::check_module(&module).diagnostics;
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "RETURN_OUT_OF_BLOCK");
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
        (
            "fn main() -> u64 { let x: i64 = 0; if x -% 1 > 3 { 1 } else { 0 } }",
            0,
        ),
        (
            "fn f(x: i64) -> u64 { let y = x - x; if y -% 1 > 3 { 1 } else { 0 } } fn main() -> u64 { f(4) }",
            0,
        ),
        (
            "fn f(x: i64) -> u64 { let y = x * 0; if y -% 1 > 3 { 1 } else { 0 } } fn main() -> u64 { f(4) }",
            0,
        ),
        (
            "fn main() -> u64 { let mut x: i64 = 3; for i in 0..4 { x -%= 1; } if x < 0 { 1 } else { 0 } }",
            1,
        ),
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
        (
            "i64",
            "let x: i64 = -7; let n = 1; x >> n",
            "r == -3",
            "r == -4",
        ),
        (
            "i64",
            "let x: i64 = -7; let n = 63; x >> n",
            "r == 0",
            "r == -1",
        ),
        ("u64", "1 << 63", "r == 0", "r == 9223372036854775808"),
        (
            "u64",
            "let n = 62; 1 << n",
            "r == 0",
            "r == 4611686018427387904",
        ),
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
            "let n: u64 = 9223372036854775808; let x: i64 = I64.from_bits(n); x",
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
        ("struct P { a: i64 }", "let p = new P { a: 0 }; p.a -% 1"),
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
    assert_claim(
        "effect E { fn read() -> i64; }",
        "i64 uses { E }",
        "E.read()",
        "r >= 0",
        VerifyStatus::FallbackSim,
    );
    for source in [
        "struct P { a: i64 }
         trait D { fn delta(self) -> i64; }
         impl D for P { fn delta(self) -> i64 { self.a } }
         fn f() -> i64 ensures |r| { r >= 0 } { let p = new P { a: -5 }; p.delta() }",
        "fn f(x: i64) -> i64 ensures |r| { r >= 0 } { x }",
        "table T { v: i64 }
         fn f(k: Key<T>) -> i64 uses { T } ensures |r| { r >= 0 } { T[k].v }",
        "fn f() -> i64 ensures |r| { r >= 0 } {
             let mut m: Map<u64, i64> = Map<u64, i64>.new(); m[1] = -5; m.get_or(1, 0)
         }",
    ] {
        assert_contract(source, VerifyStatus::ProofFailed);
    }
}

#[test]
fn smt_follows_a_return_inside_an_if_expression() {
    let body = "let c: u64 = 1; let y = if c == 1 { return 7; 2 } else { 3 }; y";
    assert_claim("", "u64", body, "r == 2", VerifyStatus::ProofFailed);
    assert_claim("", "u64", body, "r == 7", VerifyStatus::Proven);
}

#[test]
fn smt_proves_signed_loop_exit_from_invariant() {
    let body = "let mut x: i64 = 3;
        while x > -1 invariant { x >= -1 } decreases { x + 1 } { x -= 1; }";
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
        "fn f(x: u64) -> bool ensures |r| { r } { -I64.from_bits(x) <= 0 }",
        "fn inc(x: i64) -> i64 ensures |r| { r == x + 1 } { x + 1 }
         fn f(x: i64) -> bool requires { x >= 0 } decreases { inc(x) } ensures |r| { r } {
             x != 9223372036854775807
         }",
        "fn ng(x: i64) -> i64 requires { x > -9223372036854775808 } ensures |r| { r == -x } { -x }
         fn f(n: u64) -> u64 ensures |r| { r == 42 } {
             let m: i64 = -9223372036854775807;
             let a = ng(m - 1);
             n - 5
         }
         fn main() -> u64 { let mut v: Vec<u64> = []; v.push(3); f(v[0]) }",
    ] {
        assert_contract(source, VerifyStatus::ProofFailed);
    }
}

#[test]
fn smt_proves_valid_claims_at_signed_boundaries() {
    for source in [
        "fn f(x: i64) -> i64 requires { x < 9223372036854775807 }
         ensures |r| { r == x + 1 } { x + 1 }",
        "fn f() -> i64 ensures |r| { r == -9223372036854775808 } { -9223372036854775807 - 1 }",
    ] {
        assert_contract(source, VerifyStatus::Proven);
    }
}

#[test]
fn spawn_captures_inferred_signed_i64_expression() {
    let source = "
        fn main() -> i64 uses { Task } {
            let x: i64 = -10;
            let neg = x + 1;
            let ch = Channel<i64>.new();
            spawn {
                ch.send(neg / 3);
            }
            let out = ch.recv();
            Task.join_all();
            out
        }
    ";
    run(source, -3, &[Interpreter, Jit, Llvm], &[]);
}

#[test]
fn smt_wraps_signed_elements_stored_in_unsigned_vectors() {
    for (wrong, right) in [
        (
            "fn f(x: i64) -> u64 requires { x < 0 } ensures |r| { r == 77 } {
                 let mut v: Vec<u64> = []; v.push(U64.from_bits(x)); v[0]
             }",
            "fn f(x: i64) -> u64 requires { x == -3 } ensures |r| { r == 18446744073709551613 } {
                 let mut v: Vec<u64> = []; v.push(U64.from_bits(x)); v[0]
             }",
        ),
        (
            "fn f(mut v: Vec<u64>, x: i64, a: u64, b: u64) -> u64
                 requires { x < 0, v.len() == 2 } {
                 v.set(0, U64.from_bits(x)); let y = v[0]; a - b
             }",
            "fn f(mut v: Vec<u64>, x: i64, a: u64, b: u64) -> u64
                 requires { x == -1, v.len() == 2, a >= b }
                 ensures |r| { v[0] == 18446744073709551615, r == a - b } {
                 v.set(0, U64.from_bits(x)); let y = v[0]; a - b
             }",
        ),
        (
            "fn f(x: i64, a: u64, b: u64) -> u64 requires { x < 0 } {
                 let v: Vec<u64> = [1, U64.from_bits(x)]; let y = v[1]; a - b
             }",
            "fn f(x: i64, a: u64, b: u64) -> u64
                 requires { x == -1, a >= b } ensures |r| { r == 18446744073709551615 } {
                 let v: Vec<u64> = [1, U64.from_bits(x)]; let y = v[1]; let z = a - b; y
             }",
        ),
    ] {
        assert_contract(wrong, VerifyStatus::ProofFailed);
        assert_contract(right, VerifyStatus::Proven);
    }
}

#[test]
fn smt_unrolls_while_conditions_on_converted_bits_with_signed_comparison() {
    let body = "let a: u64 = 18446744073709551615;
        let mut i: i64 = 0; let mut n: u64 = 0;
        while I64.from_bits(a) < i { n += 1; i -= 1; }
        n";
    assert_claim("", "u64", body, "r == 0", VerifyStatus::ProofFailed);
    assert_claim("", "u64", body, "r == 1", VerifyStatus::Proven);
}
