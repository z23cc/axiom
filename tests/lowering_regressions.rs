use crate::engines;
use crate::support;

use std::fs;
use std::process::Command;

const JSON_LOCAL: &str = r#"module lifetime
fn user() -> str {
 let doc = Json.parse("{\"user\":\"alice_chen\"}");
 sanitize(doc.get_str("user"))
}
fn main() -> u64 {
 let doc = Json.parse("{\"user\":\"alice_chen\"}"); let x = sanitize(doc.get_str("user"));
 if Str.eq(x, "alice_chen") { 42 } else { 7 }
}
"#;

const JSON_RETURNED: &str = r#"module lifetime
fn user() -> str {
 let doc = Json.parse("{\"user\":\"alice_chen\"}");
 sanitize(doc.get_str("user"))
}
fn main() -> u64 {
 let x = user();
 if Str.eq(x, "alice_chen") { 42 } else { 7 }
}
"#;

const SHADOW: &str = r#"module trial fn main() -> u64 { let x = 7; let x = if x > 0 { x + 1 } else { x + 2 }; x }
"#;

const IF_BLOCK: &str = r#"module example
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn main() -> u64 uses { Console } {
 let res = if true { let buf = new Guard { id: 7 }; buf.id } else { 8 }; res }
"#;

const ONLY_PRE: &str = r#"module demo
fn identity(x: u64) -> u64 requires { x > 0 } { x }
fn main() -> u64 ensures |r| { r >= 0 } { identity(42) }
"#;

fn cli(name: &str, source: &str, args: &[&str]) -> String {
    let dir = std::env::temp_dir().join(format!("axiom-lowering-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("main.ax"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&dir)
        .args(args)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{name} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn check_result(output: &str, suffix: &str, drops: &[&str]) {
    assert!(output.trim_end().ends_with(suffix), "{output}");
    let events: Vec<_> = output.lines().filter(|s| s.starts_with("drop ")).collect();
    assert_eq!(events, drops, "{output}");
}

macro_rules! backend_tests {
    ($name:ident, $source:ident, $value:literal, $drops:expr_2021) => {
        mod $name {
            use super::*;

            #[test]
            fn interpreter() {
                let out = cli(
                    concat!(stringify!($name), "-interp"),
                    $source,
                    &["run", "main.ax"],
                );
                check_result(&out, concat!("=> ", $value), $drops);
            }

            #[test]
            #[cfg(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "linux", target_arch = "x86_64")
            ))]
            fn jit() {
                let out = cli(
                    concat!(stringify!($name), "-jit"),
                    $source,
                    &["run", "main.ax", "--jit"],
                );
                assert!(out.contains("JIT"), "{out}");
                check_result(&out, concat!("=> ", $value), $drops);
            }

            #[test]
            fn llvm() {
                let out = cli(
                    concat!(stringify!($name), "-llvm"),
                    $source,
                    &[
                        "build",
                        "main.ax",
                        "--target",
                        "native",
                        "-o",
                        "./program",
                        "--run",
                    ],
                );
                check_result(&out, concat!("[Axiom Native] ", $value), $drops);
            }
        }
    };
}

backend_tests!(json_string_after_last_doc_use, JSON_LOCAL, 42, &[]);
backend_tests!(json_string_returned_from_function, JSON_RETURNED, 42, &[]);
backend_tests!(shadow_initializer_reads_outer_binding, SHADOW, 8, &[]);
backend_tests!(if_expression_drops_guard_once, IF_BLOCK, 7, &["drop 7"]);
backend_tests!(requires_only_callee, ONLY_PRE, 42, &[]);

#[test]
fn requires_only_callee_is_unchecked_and_caller_proves_both_obligations() {
    let report = cli("verify", ONLY_PRE, &["check", "main.ax"]);
    assert!(
        report
            .lines()
            .any(|line| line.contains("identity#") && line.contains("Unchecked")),
        "{report}"
    );
    assert!(
        report.lines().any(|line| line.contains("main#")
            && line.contains("Proven")
            && line.contains("(2/2 obligations proven)")),
        "{report}"
    );
}

#[test]
fn literal_fields_are_evaluated_in_the_order_they_are_written() {
    let program = |body: &str| {
        format!(
            "module order
struct Size {{ width: u64, height: u64 }}
enum One {{ Some {{ a: u64 }}, None }}
struct Holder {{ x: u64, one: One }}
struct Outer {{ x: u64, pair: (u64, u64), size: Size }}
fn next(mut c: u64) -> u64 {{ c = c + 1; c }}
fn main() -> u64 {{
    let mut c = 0;
    {body}
}}"
        )
    };
    for (body, value) in [
        (
            "let s = new Size { height: next(mut c), width: next(mut c) };
    s.height * 10 + s.width",
            12,
        ),
        (
            "let h = new Holder { one: new One.Some { a: next(mut c) }, x: next(mut c) };
    let a = match h.one { One.Some as p => p.a, One.None => 0 };
    a * 10 + h.x",
            12,
        ),
        (
            "let o = new Outer {
        size: new Size { height: next(mut c), width: next(mut c) },
        pair: (next(mut c), next(mut c)),
        x: next(mut c)
    };
    let (p, q) = o.pair;
    o.size.height * 10000 + o.size.width * 1000 + p * 100 + q * 10 + o.x",
            12345,
        ),
    ] {
        engines::agree(&program(body), value);
    }

    // The direct engines and Wasm refuse a variant with more than one field.
    let variant = "module order
enum Two { Both { a: u64, b: u64 }, None }
fn next(mut c: u64) -> u64 { c = c + 1; c }
fn main() -> u64 {
    let mut c = 0;
    let t = new Two.Both { b: next(mut c), a: next(mut c) };
    match t { Two.Both as p => p.b * 10 + p.a, Two.None => 0 }
}";
    let llvm = engines::ALL[engines::ALL.len() - 1];
    engines::runs(variant, &[&["run"], llvm], "12");
}

#[test]
fn a_contract_proven_over_a_reordered_literal_is_true_on_every_engine() {
    let source = "module proven
struct P { a: u64, b: u64 }
fn dec(mut k: u64) -> u64 ensures |r| { r == old(k), k == 0 } { let r = k; k = 0; r }
fn g(k0: u64) -> u64 requires { k0 == 5 } ensures |r| { r == 5 } {
    let mut k = k0;
    let p = new P { b: dec(mut k), a: dec(mut k) };
    p.b
}
fn main() -> u64 { g(5) }";
    let (report, _) = support::cli(source, &["check"], 0);
    assert!(
        report.lines().any(|line| line.contains(" g#")
            && line.contains("Proven")
            && line.contains("(1/1 obligations proven)")),
        "{report}"
    );
    engines::agree(source, 5);
}

const DROP_BRANCHES: &str = r#"module branch_owners
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("drop", self.id); }
}
fn sink(take g: Guard) -> u64 uses { Console } { g.id }
fn maybe(c: bool) -> u64 uses { Console } {
    let g = new Guard { id: 600 };
    if c { let z = sink(take g); return z; }
    g.id
}
fn choose(c: bool) -> Guard uses { Console } {
    let a = new Guard { id: 310 };
    let b = new Guard { id: 311 };
    if c { a } else { b }
}
fn main() -> u64 uses { Console } {
    let x = maybe(true);
    let y = maybe(false);
    let a = choose(true);
    let b = choose(false);
    x + y + a.id + b.id
}
"#;

backend_tests!(
    drop_on_the_selected_path,
    DROP_BRANCHES,
    1821,
    &[
        "drop 600", "drop 600", "drop 311", "drop 310", "drop 311", "drop 310"
    ]
);

const NESTED_AND_CONDITIONAL_DROP: &str = r#"module nested_owners
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("drop", self.id); }
}
struct Holder { g: Guard, n: u64 }
struct Outer { h: Holder, tag: u64 }
impl Drop for Outer {
    fn drop(self) uses { Console } { Console.print("drop", self.tag); }
}
fn sink(take g: Guard) -> u64 uses { Console } { g.id }
fn make_holder(id: u64, n: u64) -> Holder uses { Console } {
    let g = new Guard { id: id };
    new Holder { g: g, n: n }
}
fn cond_stmt(c: bool, id: u64) -> u64 uses { Console } {
    let g = new Guard { id: id };
    if c { let v = sink(take g); }
    1
}
fn cond_expr(c: bool, id: u64) -> u64 uses { Console } {
    let g = new Guard { id: id };
    let z = if c { sink(take g) } else { g.id };
    z
}
fn cond_bind(c: bool) -> u64 uses { Console } {
    let a = new Guard { id: 41 };
    let b = new Guard { id: 42 };
    let chosen = if c { a } else { b };
    chosen.id
}
fn nested_test() -> u64 uses { Console } {
    let h = make_holder(10, 2);
    let o = new Outer { h: h, tag: 99 };
    o.h.g.id + o.h.n + o.tag
}
fn main() -> u64 uses { Console } {
    let r1 = nested_test();
    let r2 = cond_stmt(true, 11) + cond_stmt(false, 12);
    let r3 = cond_expr(true, 21) + cond_expr(false, 22);
    let r4 = cond_bind(true) + cond_bind(false);
    r1 + r2 + r3 + r4
}
"#;

backend_tests!(
    nested_struct_and_conditional_move_drops,
    NESTED_AND_CONDITIONAL_DROP,
    239,
    &[
        "drop 99", "drop 10", "drop 11", "drop 12", "drop 21", "drop 22", "drop 41", "drop 42",
        "drop 42", "drop 41",
    ]
);

#[test]
fn reject_invalid_drop_aliasing_and_moves_before_codegen() {
    for (i, (body, code)) in [
        (
            "fn leak(c: bool, g: Guard) -> Guard uses { Console } {
             let a = new Guard { id: 7 };
             if c { a } else { g }
         }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            "fn use_after_cond(c: bool) -> u64 uses { Console } {
             let g = new Guard { id: 7 };
             if c { let v = sink(take g); }
             g.id
         }",
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            "struct Holder { g: Guard, n: u64 }
         fn use_after_pack() -> u64 uses { Console } {
             let g = new Guard { id: 7 };
             let h = new Holder { g: g, n: 1 };
             g.id + h.n
         }",
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            "fn loop_move(n: u64) -> u64 uses { Console } {
             let g = new Guard { id: 7 };
             let mut i: u64 = 0;
             while i < n { let v = sink(take g); i = i + 1; }
             0
         }",
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            "struct Holder { g: Guard, n: u64 }
         fn alias_field() -> Guard uses { Console } {
             let h = new Holder { g: new Guard { id: 7 }, n: 1 };
             h.g
         }",
            "DROP_ALIAS",
        ),
        (
            "struct Holder { g: Guard, n: u64 }
         fn overwrite_field() -> u64 uses { Console } {
             let mut h = new Holder { g: new Guard { id: 7 }, n: 1 };
             h.g = new Guard { id: 8 };
             h.n
         }",
            "DROP_OVERWRITE",
        ),
        (
            "struct Holder { g: Guard, n: u64 }
         fn missing_effect() -> u64 {
             let h = new Holder { g: new Guard { id: 7 }, n: 1 };
             h.n
         }",
            "UNDECLARED_EFFECT",
        ),
        ("struct Cycle { next: Cycle }", "RECURSIVE_STRUCT"),
    ]
    .iter()
    .enumerate()
    {
        let m = axiom::parser::parse_module(&format!("{DROP_BRANCHES}\n{body}")).unwrap();
        let report = axiom::check::check_module(&m);
        assert!(
            report.diagnostics.iter().any(|d| &d.code == code),
            "case {i}: expected {code}, got {report:?}"
        );
    }
}

const FULL_SSA_ALL_BACKENDS: &str = r#"module full_ssa_all_backends

struct Inner {
    x: u64,
    y: u64,
}

struct Outer {
    inner: Inner,
    tag: u64,
}

enum Choice {
    None,
    Val { n: u64 },
}

fn bump(mut o: Outer, d: u64) -> u64 {
    o.inner = new Inner {
        x: o.inner.x + d,
        y: o.inner.y,
    };
    o.tag = o.tag + 1;
    o.inner.x + o.inner.y + o.tag
}

fn eval_choice(c: Choice, lim: u64) -> u64 {
    match c {
        Choice.Val as v if v.n > lim => v.n * 2,
        Choice.Val as v => v.n + 1,
        Choice.None => 7,
    }
}

fn main() -> u64 {
    let mut o = new Outer {
        inner: new Inner { x: 10, y: 5 },
        tag: 2,
    };
    let a = bump(mut o, 4);
    let b = eval_choice(new Choice.Val { n: o.inner.x }, 10);
    let c = eval_choice(new Choice.Val { n: 3 }, 10);
    let d = eval_choice(Choice.None, 10);
    let doc = Json.parse("{\"k\":9}");
    let k = sanitize(doc.get_u64("k"));
    a + b + c + d + k + o.inner.x + o.tag
}
"#;

backend_tests!(
    full_ssa_mut_nested_struct_match_guard_and_stdlib_json,
    FULL_SSA_ALL_BACKENDS,
    87,
    &[]
);

#[test]
fn all_three_backends_compile_full_ssa_with_zero_ast_fallback() {
    let m = axiom::parser::parse_module(FULL_SSA_ALL_BACKENDS).unwrap();
    let report = axiom::check::check_module(&m);
    assert!(!report.has_errors(), "{:?}", report.diagnostics);

    let a64 = axiom::codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
    let x64 = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
    let (ir, _, _, _) =
        axiom::codegen_llvm::emit_llvm_ir(&m, &std::collections::BTreeSet::new()).unwrap();

    assert!(a64.ssa_direct_fns >= 3, "a64={}", a64.ssa_direct_fns);
    assert!(x64.ssa_direct_fns >= 3, "x64={}", x64.ssa_direct_fns);
    for fname in ["bump", "eval_choice", "main"] {
        let def_pat = format!("@axiom_fn_{fname}(");
        let pos = ir
            .find(&def_pat)
            .unwrap_or_else(|| panic!("missing LLVM definition for {fname}"));
        let body_start = &ir[pos..(pos + 220).min(ir.len())];
        assert!(
            body_start.contains("; SSA direct") || body_start.contains("; SSA full"),
            "expected named user function `{fname}` to emit from SSA IR, saw:\n{body_start}"
        );
    }
}

const TRACK1_SSA_AND_INLINER: &str = r#"module track1_ssa
enum Val {
    A { n: u64 },
    B { n: u64 },
}
fn neg_one() -> i64 { -1 }
fn signed_neg() -> u64 {
    let x: i64 = neg_one();
    if x < 0 { 1 } else { 9 }
}
fn check_sc_vec(flag: bool) -> u64 {
    let mut v = Vec.new();
    v.push(7);
    if flag && v.get(99) > 0 { 1 } else { v.get(0) }
}
fn check_sc_div(d: u64) -> u64 {
    if d != 0 && 10 / d > 1 { 1 } else { 3 }
}
fn pick_union(c: bool) -> Val<A> | Val<B> {
    if c { new Val.A { n: 10 } } else { new Val.B { n: 22 } }
}
fn eval_union(c: bool) -> u64 {
    let u = pick_union(c);
    match u {
        Val.A as a => a.n,
        Val.B as b => b.n,
    }
}
fn str_eq_test(a: str, b: str) -> u64 {
    if a == b { 1 } else { 0 }
}
fn main() -> u64 {
    let s1 = signed_neg();
    let s2 = check_sc_vec(false);
    let s3 = check_sc_div(0);
    let s4 = eval_union(false);
    let s5 = str_eq_test("hi", "hi");
    s1 + s2 + s3 + s4 + s5
}
"#;

backend_tests!(
    track1_short_circuit_signed_inline_union_and_str_eq,
    TRACK1_SSA_AND_INLINER,
    34,
    &[]
);

const TRACK1_SIMD_AND_F64: &str = r#"module track1_simd_f64
fn sum_mut_vec(mut v: Vec<u64>, n: u64) -> u64 {
    let mut acc: u64 = 0;
    for i in 0..n {
        acc = acc + v.get(i);
    }
    acc
}
fn sum_mut_acc(mut acc: u64, n: u64) -> u64 {
    for i in 0..n {
        acc = acc + i;
    }
    acc
}
fn strict_f64_sub() -> i64 {
    let mut v = Vec.new_f64();
    v.push(10000000000000000.0);
    v.push(-10000000000000000.0);
    v.push(1.0);
    v.push(0.0);
    let mut acc: f64 = 0.0;
    for i in 0..4 {
        acc = acc - v.get(i);
    }
    if acc < -0.5 { 1 } else { 0 }
}
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    v.push(2);
    v.push(3);
    let a = sum_mut_vec(mut v, 3);
    let mut base: u64 = 10;
    let b = sum_mut_acc(mut base, 4);
    let c = strict_f64_sub();
    if c == 1 { a + b + 1 } else { 999 }
}
"#;

backend_tests!(
    track1_simd_mut_params_and_strict_f64_sub,
    TRACK1_SIMD_AND_F64,
    23,
    &[]
);

#[test]
fn track1_llvm_overflow_traps_and_par_for_stdlib_capture() {
    let guard_src = r#"module guard_ovf
fn bump(mut x: u64, reset: bool) -> u64 {
    if reset { x = 0; }
    x + 1
}
fn main() -> u64 { let mut x: u64 = 18446744073709551615; bump(mut x, false) }
"#;
    let ltinv_src = r#"module ltinv_ovf
fn bump(i: u64) -> u64 {
    for i in 0..3 { let _z = i; }
    i + 1
}
fn main() -> u64 { bump(18446744073709551615) }
"#;
    for (name, src) in [("guard_ovf", guard_src), ("ltinv_ovf", ltinv_src)] {
        let dir = std::env::temp_dir().join(format!("axiom-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("main.ax"), src).unwrap();
        let build = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .args(["build", "main.ax", "--target", "native", "-o", "./prog"])
            .output()
            .unwrap();
        assert!(build.status.success(), "{name} build failed: {build:?}");
        let run = Command::new(dir.join("prog")).output().unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            !run.status.success(),
            "{name} should have trapped on u64::MAX + 1, got {run:?}"
        );
    }

    let cap_src = r#"module cap_stdlib
table T { val: u64, }
fn main() -> u64 uses { T, Task } {
    let d = Json.parse("{}");
    T.fill_seq(2, 1);
    par_for i in 0..T.len() { T[i].val = d.len(); }
    T.sum(val)
}
"#;
    let out = cli(
        "cap-stdlib-llvm",
        cap_src,
        &[
            "build",
            "main.ax",
            "--target",
            "native",
            "-o",
            "./program",
            "--run",
        ],
    );
    assert!(out.trim_end().ends_with("[Axiom Native] 0"), "{out}");
}

const TRACK2_LAYOUT_AND_MEMO: &str = r#"module track2_layout
struct Empty {}
struct Combo { left: Empty, right: u64 }
struct Pair { a: u64, b: u64 }
enum Maybe {
    None,
    Some { val: u64 },
}
enum MaybePair {
    None,
    Some { val: Pair },
}
struct Item { m: Maybe, count: u64 }
@memo fn make_pair(n: u64) -> Pair { new Pair { a: n, b: n + 100 } }
fn echo(x: u64) -> u64 { x }
fn big_frame() -> u64 {
    let first = echo(42);
    let a0 = echo(1); let a1 = echo(1); let a2 = echo(1); let a3 = echo(1);
    let a4 = echo(1); let a5 = echo(1); let a6 = echo(1); let a7 = echo(1);
    let a8 = echo(1); let a9 = echo(1); let a10 = echo(1); let a11 = echo(1);
    let a12 = echo(1); let a13 = echo(1); let a14 = echo(1); let a15 = echo(1);
    let a16 = echo(1); let a17 = echo(1); let a18 = echo(1); let a19 = echo(1);
    let a20 = echo(1); let a21 = echo(1); let a22 = echo(1); let a23 = echo(1);
    let a24 = echo(1); let a25 = echo(1); let a26 = echo(1); let a27 = echo(1);
    let a28 = echo(1); let a29 = echo(1); let a30 = echo(1); let a31 = echo(1);
    let a32 = echo(1); let a33 = echo(1); let a34 = echo(1); let a35 = echo(1);
    let a36 = echo(1); let a37 = echo(1); let a38 = echo(1); let a39 = echo(1);
    let a40 = echo(1); let a41 = echo(1); let a42 = echo(1); let a43 = echo(1);
    let a44 = echo(1); let a45 = echo(1); let a46 = echo(1); let a47 = echo(1);
    let a48 = echo(1); let a49 = echo(1); let a50 = echo(1); let a51 = echo(1);
    let a52 = echo(1); let a53 = echo(1); let a54 = echo(1); let a55 = echo(1);
    let a56 = echo(1); let a57 = echo(1); let a58 = echo(1); let a59 = echo(1);
    let a60 = echo(1); let a61 = echo(1); let a62 = echo(1); let a63 = echo(1);
    let a64 = echo(1); let a65 = echo(1); let a66 = echo(1); let a67 = echo(1);
    let a68 = echo(1); let a69 = echo(1); let a70 = echo(1); let a71 = echo(1);
    let a72 = echo(1); let a73 = echo(1); let a74 = echo(1); let a75 = echo(1);
    let a76 = echo(1); let a77 = echo(1); let a78 = echo(1); let a79 = echo(1);
    let a80 = echo(1); let a81 = echo(1); let a82 = echo(1); let a83 = echo(1);
    let a84 = echo(1); let a85 = echo(1); let a86 = echo(1); let a87 = echo(1);
    let a88 = echo(1); let a89 = echo(1); let a90 = echo(1); let a91 = echo(1);
    let a92 = echo(1); let a93 = echo(1); let a94 = echo(1); let a95 = echo(1);
    let a96 = echo(1); let a97 = echo(1); let a98 = echo(1); let a99 = echo(1);
    let a100 = echo(1); let a101 = echo(1); let a102 = echo(1); let a103 = echo(1);
    let a104 = echo(1); let a105 = echo(1); let a106 = echo(1); let a107 = echo(1);
    let a108 = echo(1); let a109 = echo(1); let a110 = echo(1); let a111 = echo(1);
    let a112 = echo(1); let a113 = echo(1); let a114 = echo(1); let a115 = echo(1);
    let a116 = echo(1); let a117 = echo(1); let a118 = echo(1); let a119 = echo(1);
    let a120 = echo(1); let a121 = echo(1); let a122 = echo(1); let a123 = echo(1);
    let a124 = echo(1); let a125 = echo(1); let a126 = echo(1); let a127 = echo(1);
    let a128 = echo(1); let a129 = echo(1); let a130 = echo(1); let a131 = echo(1);
    let _sum = a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9 + a10 + a11 + a12 + a13 + a14 + a15
        + a16 + a17 + a18 + a19 + a20 + a21 + a22 + a23 + a24 + a25 + a26 + a27 + a28 + a29 + a30 + a31
        + a32 + a33 + a34 + a35 + a36 + a37 + a38 + a39 + a40 + a41 + a42 + a43 + a44 + a45 + a46 + a47
        + a48 + a49 + a50 + a51 + a52 + a53 + a54 + a55 + a56 + a57 + a58 + a59 + a60 + a61 + a62 + a63
        + a64 + a65 + a66 + a67 + a68 + a69 + a70 + a71 + a72 + a73 + a74 + a75 + a76 + a77 + a78 + a79
        + a80 + a81 + a82 + a83 + a84 + a85 + a86 + a87 + a88 + a89 + a90 + a91 + a92 + a93 + a94 + a95
        + a96 + a97 + a98 + a99 + a100 + a101 + a102 + a103 + a104 + a105 + a106 + a107 + a108 + a109
        + a110 + a111 + a112 + a113 + a114 + a115 + a116 + a117 + a118 + a119 + a120 + a121 + a122
        + a123 + a124 + a125 + a126 + a127 + a128 + a129 + a130 + a131;
    first
}
fn main() -> u64 {
    let mut it = new Item { m: new Maybe.None {}, count: 9 };
    it.m = new Maybe.Some { val: 77 };
    let e = new Combo { left: new Empty {}, right: 42 };
    let mp = new MaybePair.Some { val: new Pair { a: 3, b: 77 } };
    let pv = match mp {
        MaybePair.Some as s => s.val.b,
        MaybePair.None => 0,
    };
    let p1 = make_pair(7);
    let p2 = make_pair(9);
    let p3 = make_pair(7);
    let msum = p1.a + p1.b + p2.a + p2.b + p3.a + p3.b;
    big_frame() + it.count + e.right + pv + msum
}
"#;

backend_tests!(
    track2_large_frame_recursive_layout_and_memo_aggregate,
    TRACK2_LAYOUT_AND_MEMO,
    516,
    &[]
);

#[test]
fn track2_x86_64_unit_arg_wide_return_and_arm64_cache_and_abi_guards() {
    let unit_src = r#"module uunit
fn pick(a: unit, b: u64) -> u64 { b }
fn main() -> u64 { pick((), 3) }
"#;
    let m_unit = axiom::parser::parse_module(unit_src).unwrap();
    let x86_unit = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m_unit);
    assert!(x86_unit.is_ok(), "x86_64 unit arg failed: {x86_unit:?}");

    let wide_src = r#"module wide
struct Ten { a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, i: u64, j: u64 }
fn make(seed: u64) -> Ten {
    new Ten {
        a: seed + 1, b: seed + 2, c: seed + 3, d: seed + 4, e: seed + 5,
        f: seed + 6, g: seed + 7, h: seed + 8, i: seed + 9, j: seed + 10,
    }
}
fn sum_ten(t: Ten, extra: u64) -> u64 {
    t.a + t.b + t.c + t.d + t.e + t.f + t.g + t.h + t.i + t.j + extra
}
fn make_tail(n: u64, seed: u64) -> Ten {
    if n == 0 {
        return make(seed);
    }
    make_tail(n - 1, seed + 1)
}
fn main() -> u64 {
    let x = make_tail(5, 10);
    // seed becomes 15 -> 16+17+...+25 = 205, plus extra 7 = 212
    sum_ten(x, 7)
}
"#;
    let m_wide = axiom::parser::parse_module(wide_src).unwrap();
    let x86_wide = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m_wide);
    assert!(
        x86_wide.is_ok(),
        "x86_64 sret (>4-word return + >6-word stack args) failed: {x86_wide:?}"
    );
    let arm_wide = axiom::codegen_arm64::compile_to_arm64_jit_words(&m_wide);
    assert!(
        arm_wide.is_ok(),
        "ARM64 sret (>4-word return + >8-word stack args) failed: {arm_wide:?}"
    );
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let jit_res = axiom::codegen_x86_64::jit_run_native(&m_wide).unwrap();
        assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(212));
    }

    let ext_abi_src = r#"module ext_abi
extern fn axiom_str_len(s: str) -> f64;
fn main() -> f64 uses { Ffi } { sanitize(axiom_str_len("hello")) }
"#;
    let m_ext = axiom::parser::parse_module(ext_abi_src).unwrap();
    assert!(
        axiom::codegen_arm64::compile_to_arm64_jit_words(&m_ext).is_err(),
        "ARM64 should reject conflicting extern return ABI"
    );
    assert!(
        axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&m_ext).is_err(),
        "x86_64 should reject conflicting extern return ABI"
    );

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let dir = std::env::temp_dir().join(format!("axiom-cache-iso-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let show = r#"module show
fn show(s: str) -> u64 uses { Console } { Console.print(s); 3 }
fn main() -> u64 uses { Console } { show("hello") }
"#;
        let eq = r#"module eqmod
fn eq(a: str, b: str) -> bool { a == b }
fn main() -> bool { eq("abc", "abc") }
"#;
        let byref = r#"module abi_c
fn use_n(mut x: u64) -> u64 uses { Console } { Console.print("v", x); x }
fn main() -> u64 uses { Console } { let mut a: u64 = 9; use_n(mut a) }
"#;
        let byval = r#"module abi_c
fn use_n(x: u64) -> u64 uses { Console } { Console.print("v", x); x }
fn main() -> u64 uses { Console } { let a: u64 = 9; use_n(a) }
"#;
        fs::write(dir.join("show.ax"), show).unwrap();
        fs::write(dir.join("eq.ax"), eq).unwrap();
        fs::write(dir.join("byref.ax"), byref).unwrap();
        fs::write(dir.join("byval.ax"), byval).unwrap();
        let td = dir.join("tmp");
        fs::create_dir(&td).unwrap();

        let b1 = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .env("TMPDIR", &td)
            .args(["build", "show.ax", "--fast", "-o", "./show_bin"])
            .output()
            .unwrap();
        assert!(b1.status.success(), "{b1:?}");
        let r_fast = Command::new(dir.join("show_bin")).output().unwrap();
        assert!(
            String::from_utf8_lossy(&r_fast.stdout).contains("hello"),
            "{r_fast:?}"
        );
        let r_jit = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .env("TMPDIR", &td)
            .args(["run", "show.ax", "--jit"])
            .output()
            .unwrap();
        assert!(
            r_jit.status.success() && String::from_utf8_lossy(&r_jit.stdout).contains("hello"),
            "{r_jit:?}"
        );

        for run_idx in 0..2 {
            let eq_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
                .current_dir(&dir)
                .env("TMPDIR", &td)
                .args(["run", "eq.ax", "--jit"])
                .output()
                .unwrap();
            assert!(
                eq_out.status.success()
                    && String::from_utf8_lossy(&eq_out.stdout)
                        .trim_end()
                        .ends_with("=> true"),
                "eq run {run_idx} failed: {eq_out:?}"
            );
        }

        for src_name in ["byref.ax", "byval.ax"] {
            let b = Command::new(env!("CARGO_BIN_EXE_axiom"))
                .current_dir(&dir)
                .env("TMPDIR", &td)
                .args(["build", src_name, "--fast", "-o", "./abibin"])
                .output()
                .unwrap();
            assert!(b.status.success(), "{src_name} build: {b:?}");
            let ex = Command::new(dir.join("abibin")).output().unwrap();
            assert!(
                ex.status.success()
                    && String::from_utf8_lossy(&ex.stdout)
                        .trim_end()
                        .ends_with("[Axiom ARM64 Fast] 9"),
                "{src_name} exec: {ex:?}"
            );
        }

        let negsub = r#"module negsub
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(5);
    let mut acc: i64 = 0;
    let s: i64 = -1;
    for i in s..1 { acc -= I64.from_bits(v[U64.from_bits(i)]); }
    0
}
"#;
        fs::write(dir.join("negsub.ax"), negsub).unwrap();
        let neg = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .env("TMPDIR", &td)
            .args(["run", "negsub.ax", "--jit"])
            .output()
            .unwrap();
        assert!(
            !neg.status.success() && String::from_utf8_lossy(&neg.stderr).contains("out of bounds"),
            "negsub should trap OOB, got {neg:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}

const TRACK3_OWNERSHIP_AND_STDLIB: &str = r#"module track3_ownership
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("drop", self.id); }
}
struct H { g: Guard }
struct Factory { x: u64 }
impl Factory {
    fn make_guard(self) -> Guard { new Guard { id: self.x } }
    fn make_doc(self) -> JsonDoc { Json.parse("{\"a\":2}") }
}
struct C { x: u64 }
impl C {
    fn set(mut a: C) -> u64 { a.x = 42; a.x }
}
struct Packet { d: JsonDoc, id: u64 }
enum Choice { A, B }
fn sink(take g: Guard) -> u64 uses { Console } { g.id }
fn ok_h(take h: H) -> bool uses { Console } { true }
fn read_h(h: H) -> u64 { h.g.id }
fn read_doc(d: JsonDoc) -> u64 { d.len() }
@memo fn memo_doc(x: u64) -> JsonDoc { Json.parse("{\"k\":1}") }

fn test_match_val() -> u64 uses { Console } {
    let a = new Guard { id: 1 };
    let b = new Guard { id: 2 };
    let c = Choice.A;
    let g = match c { Choice.A => a, Choice.B => b, };
    g.id
}
fn test_match_take() -> u64 uses { Console } {
    let a = new Guard { id: 3 };
    let c = Choice.A;
    match c { Choice.A => sink(take a), Choice.B => a.id, }
}
fn choose_match(c: Choice) -> Guard uses { Console } {
    let a = new Guard { id: 40 };
    let b = new Guard { id: 41 };
    match c { Choice.A => a, Choice.B => b, }
}
fn test_conds_and_wrappers() -> u64 uses { Console } {
    let a = new Guard { id: 11 };
    if true { if sink(take a) > 0 { let _y = 3; } }
    let b = new Guard { id: 12 };
    if ok_h(take new H { g: b }) {
        let c = new Guard { id: 13 };
        let g = if true { sanitize(c) } else { new Guard { id: 14 } };
        let d = new Guard { id: 15 };
        let _z = false && sink(take d) > 0;
        let e = new Guard { id: 16 };
        let v = read_h(new H { g: e });
        return g.id + v;
    }
    0
}
fn test_shadow_and_inferred() -> u64 uses { Console, Task } {
    let x = new H { g: new Guard { id: 20 } };
    let x = 3;
    let g = if true { let a = new Guard { id: 21 }; a } else { let b = new Guard { id: 22 }; b };
    let f = new Factory { x: 23 };
    let m = f.make_guard();
    let ch = Channel<Guard>.new();
    ch.send(new Guard { id: 24 });
    let r: Guard = ch.recv();
    let chh = Channel<H>.new();
    let h = new H { g: new Guard { id: 25 } };
    chh.send(take h);
    let rh: H = chh.recv();
    x + g.id + m.id + r.id + rh.g.id
}
fn test_json_and_channels() -> u64 uses { Task } {
    Json.parse("{}");
    let _r0 = read_doc(Json.parse("{}"));
    let f = new Factory { x: 1 };
    let d1 = f.make_doc();
    let l1 = d1.len();
    let c1 = Choice.A;
    let l2 = match c1 { Choice.A => d1.len(), Choice.B => 0, };
    let d2 = if true { let tmp = Json.parse("{\"z\":1}"); tmp } else { Json.parse("{}") };
    let l3 = d2.len();
    let ch = Channel<JsonDoc>.new();
    ch.send(Json.parse("{}"));
    let d3 = ch.recv();
    let l4 = d3.len();
    let cp = Channel<Packet>.new();
    let dp = Json.parse("{}");
    let pkt = new Packet { d: dp, id: 5 };
    cp.send(take pkt);
    let rp: Packet = cp.recv();
    let m1 = memo_doc(1);
    let m2 = memo_doc(1);
    if true { let Json = 3; assert(Json == 3); }
    let ds = Json.parse("{}");
    let mut cval = new C { x: 1 };
    let _cs = C.set(mut cval);
    l1 + l2 + l3 + l4 + rp.id + m1.len() + m2.len() + ds.len() + cval.x
}
fn main() -> u64 uses { Console, Mem, Task } {
    let before = Mem.live_allocs();
    let r1 = test_match_val();
    let r2 = test_match_take();
    let g = choose_match(Choice.B);
    let r3 = g.id;
    let r4 = test_conds_and_wrappers();
    let r5 = test_shadow_and_inferred();
    let r6 = test_json_and_channels();
    let leak = Mem.live_allocs() - before;
    r1 + r2 + r3 + r4 + r5 + r6 + leak * 1000
}
"#;

backend_tests!(
    track3_match_conds_shadow_temps_channels_and_stdlib_zero_leak,
    TRACK3_OWNERSHIP_AND_STDLIB,
    222,
    &[
        "drop 1", "drop 2", "drop 3", "drop 40", "drop 11", "drop 12", "drop 16", "drop 15",
        "drop 13", "drop 25", "drop 24", "drop 23", "drop 21", "drop 20", "drop 41",
    ]
);

#[test]
fn track3_rejects_visibility_encapsulation_and_ownership_violations() {
    let cases: &[(&str, &str)] = &[
        (
            r#"module t
            fn main() -> u64 { let d = Json.parse("{}"); let a = new JsonDoc { raw: d.raw }; a.len() }"#,
            "PRIVATE_FIELD_ACCESS",
        ),
        (
            r#"module t
            fn main() -> u64 { let d = Json.parse("{}"); sanitize(axiom_json_doc_len(d.raw)) }"#,
            "PRIVATE_SYMBOL_ACCESS",
        ),
        (
            r#"module t
            fn h(a: str, b: str) -> str { "ok" }
            fn main() -> u64 { let r = HttpRouter.new(); let h = 3; r.route_fn("GET", "/", h); 0 }"#,
            "ROUTE_FN_INVALID_HANDLER",
        ),
        (
            r#"module t
            fn h(mut a: str, b: str) -> str { a }
            fn main() -> u64 { let r = HttpRouter.new(); r.route_fn("GET", "/", h); 0 }"#,
            "ROUTE_FN_SIGNATURE_MISMATCH",
        ),
        (
            r#"module t
            struct H { v: Vec<u64> }
            fn get() -> Vec<u64> { let v = Vec.new(); let h = new H { v: v }; h.v }
            fn main() -> u64 { let _v = get(); 0 }"#,
            "DROP_ALIAS",
        ),
        (
            r#"module t
            struct H { v: Vec<u64> }
            fn main() -> u64 { let a = Vec.new(); let b = Vec.new(); let mut h = new H { v: a }; h.v = b; 0 }"#,
            "DROP_OVERWRITE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct C { x: u64 }
            impl C { fn consume(take g: G) -> u64 uses { Console } { g.id } }
            fn borrow(g: G) -> u64 uses { Console } { C.consume(take g) }
            fn main() -> u64 uses { Console } { let g = new G { id: 1 }; borrow(g) }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct C { x: u64 }
            impl C { fn consume(take g: G) -> u64 uses { Console } { g.id } }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let x = C.consume(take a); x + a.id }"#,
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct C { x: u64 }
            impl C { fn consume(take g: G) -> u64 uses { Console } { g.id } }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; C.consume(a) }"#,
            "AFFINE_MISSING_TAKE",
        ),
        (
            r#"module t
            struct C { x: u64 }
            impl C { fn set(mut a: C) -> u64 { a.x = 2; a.x } }
            fn main() -> u64 { let a = new C { x: 1 }; C.set(mut a) }"#,
            "MVS_IMMUTABLE_BORROW_AS_MUT",
        ),
        (
            r#"module t
            struct C { x: u64 }
            impl C { fn get(z: u64) -> u64 { z } }
            fn main() -> u64 { let t = new C { x: 1 }; t.get(2) }"#,
            "STATIC_METHOD_ON_INSTANCE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G }
            fn ok(take h: H, i: u64) -> bool uses { Console } { i == 0 }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let mut i: u64 = 0; while ok(take new H { g: a }, i) { i = i + 1; } i }"#,
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let _h = new H { g: sanitize(a) }; a.id }"#,
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            type GG = G where true;
            struct H { g: GG }
            fn main() -> u64 { let _h = new H { g: new G { id: 1 } }; 0 }"#,
            "UNDECLARED_EFFECT",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            fn main() -> u64 uses { Console } { let a = if false { new G { id: 1 } } else { 5 }; a.id }"#,
            "TYPE_MISMATCH",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let mut i: u64 = 0; while i < 2 { let _h = new H { g: a }; let a = 7; i = i + 1; } 0 }"#,
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; arena { let _h = new H { g: a }; } a.id }"#,
            "AFFINE_USE_AFTER_MOVE",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G, n: u64 }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let b = new G { id: 2 }; let h = new H { g: a, g: b, n: 3 }; h.n }"#,
            "DUPLICATE_FIELD",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G, n: u64 }
            fn main() -> u64 uses { Console } { let h = new H { n: 3 }; h.n }"#,
            "MISSING_FIELD",
        ),
    ];
    for (idx, (src, code)) in cases.iter().enumerate() {
        let m = axiom::parser::parse_module(src).unwrap();
        let rep = axiom::check::check_module(&m);
        assert!(
            rep.diagnostics.iter().any(|d| d.code == *code),
            "case {idx}: expected {code}, got {:?}",
            rep.diagnostics
        );
    }

    // Cross-module `priv` impl method rejection
    let dir = std::env::temp_dir().join(format!("axiom-priv-method-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("privlib.ax"),
        "module privlib\npub struct Helper { x: u64 }\nimpl Helper { priv fn hidden() -> u64 { 44 } }\n",
    )
    .unwrap();
    fs::write(
        dir.join("main.ax"),
        "module main\nimport privlib;\nfn main() -> u64 { Helper.hidden() }\n",
    )
    .unwrap();
    let ws = axiom::workspace::load_workspace(&dir.join("main.ax")).unwrap();
    let rep = axiom::check::check_module(&ws.merged);
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        rep.diagnostics
            .iter()
            .any(|d| d.code == "PRIVATE_SYMBOL_ACCESS"),
        "expected PRIVATE_SYMBOL_ACCESS for priv impl method, got {:?}",
        rep.diagnostics
    );

    // Faulting interpreter test releases opaque ForeignPtr allocations cleanly
    let fault_dir = std::env::temp_dir().join(format!("axiom-fault-drop-{}", std::process::id()));
    fs::create_dir(&fault_dir).unwrap();
    fs::write(
        fault_dir.join("main.ax"),
        "module t\ntest first { let _d = Json.parse(\"{}\"); assert(false); }\ntest second { assert(Mem.live_allocs() == 0); }\n",
    )
    .unwrap();
    let tout = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&fault_dir)
        .args(["test", "main.ax"])
        .output()
        .unwrap();
    fs::remove_dir_all(&fault_dir).unwrap();
    let stdout = String::from_utf8_lossy(&tout.stdout);
    assert!(
        stdout.contains("test \"first\" ... FAILED")
            && stdout.contains("test \"second\" ... ok")
            && stdout.contains("1 passed; 1 failed"),
        "expected clean ForeignPtr drop on test fault, got:\n{stdout}"
    );
}

// ============================================================================
// Round-2 Review Regressions:
// - Evaluation-order preservation in SSA inliner & drop_pass temp hoisting
// - Short-circuit RHS owned temporaries (no speculative OOB / div-by-zero)
// - Container `.get()` borrowing & `.set()`/`.push()` non-premature drops
// - Stdlib & drop-glue purity guard against SSA DCE (0-leak loops)
// - `spawn` & `arena` conditional move ownership transfer
// - Exhaustive `spawn` race checks (`sanitize(...)`), `match` bind borrow,
//   diverging / discarded / union match arms, generic ADT drops, stdlib hijack
// - ARM64 enum-layout cache invalidation & f64 Vec index coercion
// ============================================================================

fn assert_all_backends_trace(name: &str, src: &str, expected_lines: &[&str], expected_val: &str) {
    let dir = std::env::temp_dir().join(format!("axiom-r2-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fpath = dir.join("main.ax");
    fs::write(&fpath, src).unwrap();

    // 1. Interpreter
    let i_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["run", fpath.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(i_out.status.success(), "{name} interp failed: {:?}", i_out);
    let i_str = String::from_utf8(i_out.stdout).unwrap();
    let i_lines: Vec<&str> = i_str
        .lines()
        .filter(|l| !l.starts_with('['))
        .map(str::trim)
        .collect();
    assert_eq!(i_lines, expected_lines, "{name} interp trace:\n{i_str}");
    assert!(
        i_str.trim_end().ends_with(&format!("=> {expected_val}")),
        "{name} interp val:\n{i_str}"
    );

    // 2. ARM64/x86_64 JIT
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let j_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .env("TMPDIR", &dir)
            .args(["run", fpath.to_str().unwrap(), "--jit"])
            .output()
            .unwrap();
        assert!(j_out.status.success(), "{name} jit failed: {:?}", j_out);
        let j_str = String::from_utf8(j_out.stdout).unwrap();
        let j_lines: Vec<&str> = j_str
            .lines()
            .filter(|l| !l.contains("[Axiom Native Zero-Disk JIT"))
            .map(str::trim)
            .collect();
        assert_eq!(j_lines, expected_lines, "{name} jit trace:\n{j_str}");
        assert!(
            j_str.trim_end().ends_with(&format!("=> {expected_val}")),
            "{name} jit val:\n{j_str}"
        );
    }

    // 3. LLVM Native
    let bin = dir.join("out_bin");
    let b_out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "build",
            fpath.to_str().unwrap(),
            "--target",
            "native",
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        b_out.status.success(),
        "{name} llvm build failed: {:?}",
        b_out
    );
    let l_out = Command::new(&bin).output().unwrap();
    assert!(
        l_out.status.success(),
        "{name} llvm run failed: {:?}",
        l_out
    );
    let l_str = String::from_utf8(l_out.stdout).unwrap();
    let l_lines: Vec<&str> = l_str
        .lines()
        .filter(|l| !l.starts_with("[Axiom Native]"))
        .map(str::trim)
        .collect();
    assert_eq!(l_lines, expected_lines, "{name} llvm trace:\n{l_str}");
    assert!(
        l_str
            .trim_end()
            .ends_with(&format!("[Axiom Native] {expected_val}")),
        "{name} llvm val:\n{l_str}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn r2_inliner_eval_order_and_short_circuit_temp_hoisting() {
    assert_all_backends_trace(
        "r2_order",
        r#"
module r2_order

struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } {
        Console.print("drop", self.id);
    }
}

fn bump(mut n: u64) -> u64 { n += 1; n }
fn dbl(x: u64) -> u64 { x * 2 }
fn combine_pair(a: u64, b: u64) -> u64 { a * 100 + b }
fn mkv(i: u64) -> Vec<u64> { let mut v = Vec.new(); v.push(i); v }
fn first(v: Vec<u64>) -> u64 { v.get(0) }
fn pushy(mut v: Vec<u64>) -> u64 { v.push(9); v.len() }
fn cp(v: Vec<u64>) -> Vec<u64> { let mut r = Vec.new(); r.push(v.len()); r }
fn bump10(mut n: u64) -> u64 { n = n + 10; n }
fn sink(take g: Guard) -> u64 uses { Console } { Console.print("sink", g.id); g.id }
fn peek(g: Guard) -> u64 uses { Console } { g.id }
fn mk(i: u64) -> Guard uses { Console } { Console.print("mk", i); new Guard { id: i } }
fn tick(i: u64) -> u64 uses { Console } { Console.print("tick", i); i }

fn sc_plain(v: Vec<u64>, i: u64) -> bool {
    i < v.len() && first(mkv(v.get(i))) == 3
}

fn sc_guard_oob(v: Vec<u64>, i: u64) -> bool uses { Console } {
    i < v.len() && peek(mk(v.get(i))) == 3
}

fn sc_guard_div(d: u64) -> bool uses { Console } {
    d != 0 && peek(new Guard { id: 10 / d }) == 5
}

fn main() -> u64 uses { Console } {
    // Review B P1: inliner must preserve left-to-right operand evaluation order
    let mut n1: u64 = 5;
    let eo1 = n1 + dbl(bump(mut n1));
    let mut n2: u64 = 5;
    let eo2 = combine_pair(n2, dbl(bump(mut n2)));
    Console.print("eo", eo1 * 1000 + eo2);

    // Review A P0 #1: short-circuit RHS owned temporaries
    let mut v = Vec.new();
    v.push(3);
    let p_ok = if sc_plain(v, 0) && !sc_plain(v, 5) { 1 } else { 0 };
    let oob_ok = if sc_guard_oob(v, 0) && !sc_guard_oob(v, 5) { 1 } else { 0 };
    let div_ok = if sc_guard_div(2) && !sc_guard_div(0) { 1 } else { 0 };

    // Review A P0 #1: temp hoisting must not reorder earlier operands
    let mut v2 = Vec.new();
    let ord_push = pushy(mut v2) * 10 + first(cp(v2));
    let mut n3: u64 = 1;
    let ord_vec = bump10(mut n3) + first(mkv(n3));
    let ord_trace = tick(1) + peek(mk(2));

    // Exhaustive FormatStr move collection (`fmt_take`)
    let fguard = new Guard { id: 7 };
    let s = f"v={sink(take fguard)}";
    Console.print(s);

    eo1 + eo2 + p_ok + oob_ok + div_ok + ord_push + ord_vec + ord_trace
}
"#,
        &[
            "eo 17512", "mk 3", "drop 3", "drop 5", "tick 1", "mk 2", "drop 2", "sink 7", "drop 7",
            "v=7",
        ],
        "568",
    );
}

#[test]
fn r2_containers_stdlib_zero_leak_arena_and_generics() {
    assert_all_backends_trace(
        "r2_mem",
        r#"
module r2_mem

struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } {
        Console.print("drop", self.id);
    }
}

struct HolderVec { v: Vec<u64>, n: u64 }
struct GenBox<T> { v: T }

fn mkv(i: u64) -> Vec<u64> { let mut v = Vec.new(); v.push(i); v }
fn look(m: Map<u64, Vec<u64>>, k: u64) -> u64 { let a = m.get(k); a.get(0) }
fn mk_doc(i: u64) -> JsonDoc { Json.parse("{}") }
fn mk_hv(i: u64) -> HolderVec { let mut v = Vec.new(); v.push(i); new HolderVec { v: v, n: i } }
fn hv_n(h: HolderVec) -> u64 { h.n }
fn sink(take g: Guard) -> u64 uses { Console } { Console.print("sink", g.id); g.id }
fn mk(i: u64) -> Guard uses { Console } { Console.print("mk", i); new Guard { id: i } }
fn union_match(k: u64) -> u64 | str { match k { 1 => 5, _ => "s" } }

fn loop_docs() -> u64 {
    let mut s: u64 = 0;
    for i in 0..100 {
        let d = mk_doc(i);
        s += d.len();
    }
    s
}

fn loop_hv() -> u64 {
    let mut s: u64 = 0;
    for i in 0..100 {
        let h = mk_hv(i);
        s += hv_n(h);
    }
    s
}

fn arena_cond_case(c: bool) -> u64 uses { Console } {
    let a = new Guard { id: 4 };
    arena {
        if c {
            let _z = sink(take a);
        }
    }
    0
}

fn test_leaf_mixed_f64() -> u64 {
    let p: u64 = 13835058055282163712;
    let ok = p > 0.0 && (p + 0.0) > 1000000000000.0;
    if ok { 1 } else { 0 }
}

fn main() -> u64 uses { Console, Mem, Task } {
    // Review A P0 #2: Map<u64, Vec<u64>> borrow + temp store + Map<u64, JsonDoc>
    let mut mv = Map<u64, Vec<u64>>.new();
    let v0 = mkv(7);
    mv.set(1, v0);
    let c1 = look(mv, 1) + look(mv, 1);

    let mut mv2 = Map<u64, Vec<u64>>.new();
    mv2.set(1, mkv(8));
    let a2 = mv2.get(1);
    let _b2 = mkv(9);
    let c2 = a2.get(0);

    let mut mj = Map<u64, JsonDoc>.new();
    let d1 = Json.parse("{\"x\":1}");
    mj.set(1, d1);
    let d2 = mj.get(1);
    let c3 = d2.len();

    // Review A P0 #3: stdlib & drop-glue calls must not be DCE'd as pure
    let base_allocs = Mem.live_allocs();
    let d4_sum = loop_docs();
    let d4_live = Mem.live_allocs() - base_allocs;
    let d8_sum = loop_hv();
    let d8_live = Mem.live_allocs() - base_allocs;
    Console.print("live", d4_live + d8_live);

    // Review A P1 #1: conditional move inside arena
    let _a = arena_cond_case(true) + arena_cond_case(false);

    // Review A P1 #3: discarded Channel<Struct>.recv() still drops payload
    let ch = Channel<Guard>.new();
    ch.send(new Guard { id: 6 });
    ch.recv();

    // Review A P1 #4: discarded match with heterogeneous arm types & union match
    let _u = union_match(1);
    let mut v3 = Vec.new();
    let k: u64 = 1;
    match k { 1 => v3.push(3), _ => v3.len() };
    let m_len = v3.len();

    // Review A P1 #5: generic struct holding Drop type drops across I/J/L
    let gb = new GenBox<Guard> { v: mk(9) };
    let g_id = gb.v.id;

    // Review C #9: mixed u64/f64 leaf bail-out
    let mix = test_leaf_mixed_f64();

    c1 + c2 + c3 + d4_sum + d8_sum + m_len + g_id + mix
}
"#,
        &[
            "live 0", "sink 4", "drop 4", "drop 4", "drop 6", "mk 9", "drop 9",
        ],
        "4984",
    );
}

#[test]
fn r2_spawn_drop_counts_diverging_match_and_j_vec() {
    let dir = std::env::temp_dir().join(format!("axiom-r2-spawn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // Review A P0 #5 (`spawn_branch`) & P1 #2 (`spawn_cond_inner`): exact drop counts across I/J/L
    let spawn_branch_src = r#"
module r2_spawn_branch
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn sink(take g: Guard) -> u64 uses { Console } { Console.print("sink", g.id); g.id }
fn f(c: bool, done: Channel<u64>) -> u64 uses { Console, Task } {
    let a = new Guard { id: 1 };
    if c { spawn { let _z = sink(take a); done.send(1); } }
    0
}
fn main() -> u64 uses { Console, Task } {
    let done = Channel<u64>.new();
    let r1 = f(true, done);
    let _w = done.recv();
    Task.join_all();
    let r2 = f(false, done);
    r1 + r2
}
"#;
    let sb_path = dir.join("spawn_branch.ax");
    fs::write(&sb_path, spawn_branch_src).unwrap();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    let modes: &[&str] = &["interp", "jit", "llvm"];
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    let modes: &[&str] = &["interp", "llvm"];
    for &mode in modes {
        let out = if mode == "interp" {
            Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args(["run", sb_path.to_str().unwrap()])
                .output()
                .unwrap()
        } else if mode == "jit" {
            Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args(["run", sb_path.to_str().unwrap(), "--jit"])
                .output()
                .unwrap()
        } else {
            let bin = dir.join("spawn_branch_bin");
            let b = Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args([
                    "build",
                    sb_path.to_str().unwrap(),
                    "--target",
                    "native",
                    "-o",
                    bin.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(b.status.success(), "llvm build failed: {:?}", b);
            Command::new(&bin).output().unwrap()
        };
        assert!(
            out.status.success(),
            "spawn_branch {mode} failed: {:?}",
            out
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let drops = stdout.lines().filter(|l| l.trim() == "drop 1").count();
        assert_eq!(
            drops, 2,
            "spawn_branch {mode} expected 2 drops, got:\n{stdout}"
        );
    }

    let spawn_inner_src = r#"
module r2_spawn_inner
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn sink(take g: Guard) -> u64 uses { Console } { Console.print("sink", g.id); g.id }
fn f(c: bool, done: Channel<u64>) -> u64 uses { Console, Task } {
    let a = new Guard { id: 1 };
    spawn {
        if c { let _z = sink(take a); }
        done.send(1);
    }
    0
}
fn main() -> u64 uses { Console, Task } {
    let done = Channel<u64>.new();
    let r = f(false, done);
    let _w = done.recv();
    Task.join_all();
    r
}
"#;
    let si_path = dir.join("spawn_inner.ax");
    fs::write(&si_path, spawn_inner_src).unwrap();
    for &mode in modes {
        let out = if mode == "interp" {
            Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args(["run", si_path.to_str().unwrap()])
                .output()
                .unwrap()
        } else if mode == "jit" {
            Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args(["run", si_path.to_str().unwrap(), "--jit"])
                .output()
                .unwrap()
        } else {
            let bin = dir.join("spawn_inner_bin");
            let b = Command::new(env!("CARGO_BIN_EXE_axiom"))
                .args([
                    "build",
                    si_path.to_str().unwrap(),
                    "--target",
                    "native",
                    "-o",
                    bin.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(b.status.success(), "llvm build failed: {:?}", b);
            Command::new(&bin).output().unwrap()
        };
        assert!(out.status.success(), "spawn_inner {mode} failed: {:?}", out);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let drops = stdout.lines().filter(|l| l.trim() == "drop 1").count();
        assert_eq!(
            drops, 1,
            "spawn_inner {mode} expected 1 drop, got:\n{stdout}"
        );
    }

    // Review B P1 #2: diverging match arm (`if { return } else { return }`) on JIT & LLVM
    let div_src = r#"
module r2_diverging_match
fn f(x: u64) -> u64 {
    let y = match x {
        0 => 10,
        1 => 20,
        _ => if x > 5 { return 99; } else { return 98; },
    };
    y + 1
}
fn main() -> u64 {
    f(0) * 1000000 + f(1) * 10000 + f(3) * 100 + f(9)
}
"#;
    let div_path = dir.join("div_match.ax");
    fs::write(&div_path, div_src).unwrap();
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let j = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(["run", div_path.to_str().unwrap(), "--jit"])
            .output()
            .unwrap();
        assert!(j.status.success(), "div_match jit failed: {:?}", j);
        assert!(
            String::from_utf8_lossy(&j.stdout).contains("=> 11219899"),
            "div_match jit wrong output: {}",
            String::from_utf8_lossy(&j.stdout)
        );
    }
    let div_bin = dir.join("div_match_bin");
    let b = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "build",
            div_path.to_str().unwrap(),
            "--target",
            "native",
            "-o",
            div_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(b.status.success(), "div_match llvm build failed: {:?}", b);
    let l = Command::new(&div_bin).output().unwrap();
    assert!(l.status.success());
    assert!(String::from_utf8_lossy(&l.stdout).contains("11219899"));

    let jv_src = r#"module r2_jvec
fn main() -> u64 {
    let mut v = Vec<JsonDoc>.new();
    v.push(Json.parse("{\"x\":1}"));
    let d = v.get(0);
    d.len()
}
"#;
    engines::runs(jv_src, engines::ALL, "1");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn r2_rejects_spawn_sanitize_uaf_match_bind_dup_and_stdlib_hijack() {
    let cases: &[(&str, &str)] = &[
        // Review B P0: `spawn` capturing parent `JsonDoc` through `sanitize(...)`
        (
            r#"module t
            fn main() -> u64 {
                let ch = Channel<u64>.new();
                for i in 0..4 {
                    let doc = Json.parse("{\"a\":4}");
                    spawn { ch.send(sanitize(doc.get_u64("a"))); }
                }
                ch.recv()
            }"#,
            "CONCURRENT_SHARED_OWNED_HANDLE",
        ),
        // Review B P0: `spawn` capturing parent `Map` through `sanitize(...)`
        (
            r#"module t
            fn main() -> u64 {
                let ch = Channel<u64>.new();
                let mut m = Map.new();
                m.set(0, 7);
                spawn { ch.send(sanitize(m.get(0))); }
                ch.recv()
            }"#,
            "CONCURRENT_SHARED_OWNED_HANDLE",
        ),
        // Review A P0 #4: `match` Pattern::Bind cannot duplicate/escape/move owned scrutinee
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let r = match a { let b => b }; r.id }"#,
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct H { g: G, n: u64 }
            fn main() -> u64 uses { Console } { let a = new G { id: 1 }; let h = match a { let b => new H { g: b, n: 2 } }; h.n }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            struct K { g: G, n: u64 }
            fn sink(take g: G) -> u64 uses { Console } { g.id }
            fn main() -> u64 uses { Console } { let h = new K { g: new G { id: 1 }, n: 2 }; match h.g { let b => sink(take b) } }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
            fn main() -> u64 uses { Console } {
                let ch = Channel<G>.new();
                let a = new G { id: 1 };
                match a { let b => ch.send(take b) };
                let r: G = ch.recv();
                r.id
            }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        // Review A P1 #6: user fn colliding with private stdlib extern symbol
        (
            r#"module t
            fn axiom_json_doc_len(d: Ptr) -> u64 { 99 }
            fn main() -> u64 { let d = Json.parse("{\"x\":1}"); d.len() }"#,
            "RESERVED_SYMBOL",
        ),
    ];
    for (idx, (src, code)) in cases.iter().enumerate() {
        let m = axiom::parser::parse_module(src).unwrap();
        let rep = axiom::check::check_module(&m);
        assert!(
            rep.diagnostics.iter().any(|d| d.code == *code),
            "r2 reject case {idx}: expected {code}, got {:?}",
            rep.diagnostics
        );
    }
}

#[test]
fn r2_arm64_enum_cache_invalidation_and_x86_f64_vec_index() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let base = std::env::temp_dir().join(format!("axiom-r2-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        // Review C P0: enum variant reorder, insertion, and payload type change while keeping the
        // enum-reading function text identical so only the enum layout fingerprint invalidates cache.
        let pairs: &[(&str, &str, &str, &str, &str)] = &[
            (
                "reorder",
                r#"module demo
enum Color { Red, Blue, }
fn pick(c: Color, n: u64) -> u64 { if n > 0 { return pick(c, n - 1); } match c { Color.Red as r => 111, Color.Blue as b => 222, } }
fn main() -> u64 { pick(Color.Red, 3) }"#,
                r#"module demo
enum Color { Blue, Red, }
fn pick(c: Color, n: u64) -> u64 { if n > 0 { return pick(c, n - 1); } match c { Color.Red as r => 111, Color.Blue as b => 222, } }
fn main() -> u64 { pick(Color.Red, 4) }"#,
                "=> 111",
                "[Axiom ARM64 Fast] 111",
            ),
            (
                "insert",
                r#"module demo
enum Op { Add, Mul, }
fn ev(o: Op, a: u64, b: u64, n: u64) -> u64 { if n > 0 { return ev(o, a, b, n - 1); } match o { Op.Add => a + b, Op.Mul => a * b, _ => 0, } }
fn main() -> u64 { ev(Op.Add, 6, 7, 1) }"#,
                r#"module demo
enum Op { Neg, Add, Mul, }
fn ev(o: Op, a: u64, b: u64, n: u64) -> u64 { if n > 0 { return ev(o, a, b, n - 1); } match o { Op.Add => a + b, Op.Mul => a * b, _ => 0, } }
fn main() -> u64 { ev(Op.Mul, 6, 7, 1) }"#,
                "=> 42",
                "[Axiom ARM64 Fast] 42",
            ),
            (
                "payload",
                r#"module demo
enum M { V { x: u64 }, None, }
fn conv(m: M, n: u64) -> f64 { if n > 0 { return conv(m, n - 1); } match m { M.V as s => s.x * 1.0, M.None => 0.0, } }
fn main() -> f64 { conv(new M.V { x: 7 }, 3) }"#,
                r#"module demo
enum M { V { x: f64 }, None, }
fn conv(m: M, n: u64) -> f64 { if n > 0 { return conv(m, n - 1); } match m { M.V as s => s.x * 1.0, M.None => 0.0, } }
fn main() -> f64 { conv(new M.V { x: 7.5 }, 3) }"#,
                "=> 7.5",
                "[Axiom Native] 7.5",
            ),
        ];

        for (tag, src1, src2, expected_jit, expected_fast) in pairs {
            for mode in ["jit", "fast"] {
                let td = base.join(format!("{tag}_{mode}"));
                fs::create_dir_all(&td).unwrap();
                let f1 = td.join("v1.ax");
                let f2 = td.join("v2.ax");
                fs::write(&f1, src1).unwrap();
                fs::write(&f2, src2).unwrap();
                if mode == "jit" {
                    let o1 = Command::new(env!("CARGO_BIN_EXE_axiom"))
                        .env("TMPDIR", &td)
                        .args(["run", f1.to_str().unwrap(), "--jit"])
                        .output()
                        .unwrap();
                    assert!(o1.status.success(), "{tag} v1 jit failed: {:?}", o1);
                    let o2 = Command::new(env!("CARGO_BIN_EXE_axiom"))
                        .env("TMPDIR", &td)
                        .args(["run", f2.to_str().unwrap(), "--jit"])
                        .output()
                        .unwrap();
                    assert!(o2.status.success(), "{tag} v2 jit failed: {:?}", o2);
                    let s2 = String::from_utf8_lossy(&o2.stdout);
                    assert!(
                        s2.trim_end().ends_with(expected_jit),
                        "{tag} v2 jit stale cache! expected suffix {expected_jit}, got:\n{s2}"
                    );
                } else {
                    let b1 = td.join("b1");
                    let b2 = td.join("b2");
                    let c1 = Command::new(env!("CARGO_BIN_EXE_axiom"))
                        .env("TMPDIR", &td)
                        .args([
                            "build",
                            f1.to_str().unwrap(),
                            "--fast",
                            "-o",
                            b1.to_str().unwrap(),
                        ])
                        .output()
                        .unwrap();
                    assert!(c1.status.success(), "{tag} v1 fast failed: {:?}", c1);
                    let c2 = Command::new(env!("CARGO_BIN_EXE_axiom"))
                        .env("TMPDIR", &td)
                        .args([
                            "build",
                            f2.to_str().unwrap(),
                            "--fast",
                            "-o",
                            b2.to_str().unwrap(),
                        ])
                        .output()
                        .unwrap();
                    assert!(c2.status.success(), "{tag} v2 fast failed: {:?}", c2);
                    let r2 = Command::new(&b2).output().unwrap();
                    assert!(r2.status.success());
                    let s2 = String::from_utf8_lossy(&r2.stdout);
                    assert!(
                        s2.trim_end().ends_with(expected_fast),
                        "{tag} v2 fast stale cache! expected suffix {expected_fast}, got:\n{s2}"
                    );
                }
            }
        }
        let _ = fs::remove_dir_all(&base);
    }

    // Review C P1-a: x86_64 JIT build succeeds with f64 Vec.get / Vec.set index coercion
    let x86_src = r#"
module demo
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(50); v.push(60); v.push(1);
    let _q = v.get(2);
    v.set(0.0, 9);
    v.get(0.0) * 100 + v.get(1)
}
"#;
    let x86_m = axiom::parser::parse_module(x86_src).unwrap();
    let compiled = axiom::codegen_x86_64::compile_to_x86_64_jit_bytes(&x86_m)
        .expect("x86_64 JIT build must succeed with f64 Vec index coercion");
    assert!(!compiled.bytes.is_empty());
}

#[test]
fn r3_spawn_for_bounds_diverging_match_types_and_container_provenance() {
    // 1. Static checker rejections (Review B P0 `sf1`/`sf2`, Review A P0/P1 `c2`/`g3` & escapes)
    let reject_cases: &[(&str, &str)] = &[
        (
            r#"module t
            fn main() -> u64 {
                let ch = Channel<u64>.new();
                for i in 0..4 {
                    let doc = Json.parse("{\"a\":4}");
                    spawn { let mut n: u64 = 0; for j in 0..doc.len() { n += 1; } ch.send(n); }
                }
                ch.recv()
            }"#,
            "CONCURRENT_SHARED_OWNED_HANDLE",
        ),
        (
            r#"module t
            fn main() -> u64 {
                let ch = Channel<u64>.new();
                let mut v = Vec.new();
                v.push(4);
                spawn { let mut n: u64 = 0; for j in 0..v.get(0) { n += 1; } ch.send(n); }
                ch.recv()
            }"#,
            "CONCURRENT_SHARED_OWNED_HANDLE",
        ),
        (
            r#"module t
            fn mkv(i: u64) -> Vec<u64> { let mut v = Vec.new(); v.push(i); v }
            fn f(m: Map<u64, Vec<u64>>, c: bool) -> u64 {
                let a = if c { let t = m.get(1); t } else { mkv(2) };
                a.get(0)
            }
            fn main() -> u64 { let mut m = Map<u64, Vec<u64>>.new(); m.set(1, mkv(7)); f(m, true) }"#,
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
            fn sink(take g: G) -> u64 uses { Console } { g.id }
            fn main() -> u64 uses { Console } {
                let mut v = Vec<G>.new();
                v.push(new G { id: 1 });
                let a = v.get(0);
                sink(take a)
            }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            fn escape_map(m: Map<u64, Vec<u64>>) -> Vec<u64> { m.get(1) }
            fn main() -> u64 { 0 }"#,
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            r#"module t
            fn sinkv(take v: Vec<u64>) -> u64 { v.get(0) }
            fn bad(m: Map<u64, Vec<u64>>) -> u64 { sinkv(take m.get(1)) }
            fn main() -> u64 { 0 }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        // Review A R4 P1: non-`take` `ch.send(...)` must also reject borrowed container elements (`k1`-`k3`, `k14`)
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
            fn main() -> u64 uses { Console } {
                let mut v = Vec<G>.new();
                v.push(new G { id: 1 });
                let ch = Channel<G>.new();
                ch.send(v.get(0));
                let r: G = ch.recv();
                r.id
            }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
            fn main() -> u64 uses { Console } {
                let mut v = Vec<G>.new();
                v.push(new G { id: 1 });
                let ch = Channel<G>.new();
                ch.send(if v.len() > 0 { v.get(0) } else { new G { id: 3 } });
                let r: G = ch.recv();
                r.id
            }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            struct G { id: u64 }
            impl Drop for G { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
            fn main() -> u64 uses { Console } {
                let mut v = Vec<G>.new();
                v.push(new G { id: 1 });
                let ch = Channel<G>.new();
                ch.send(match v.len() { 1 => v.get(0), _ => new G { id: 3 } });
                let r: G = ch.recv();
                r.id
            }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            r#"module t
            fn mkv(i: u64) -> Vec<u64> { let mut v = Vec.new(); v.push(i); v }
            fn f(m: Map<u64, Vec<u64>>) -> u64 { let ch = Channel<Vec<u64>>.new(); ch.send(m.get(1)); let r: Vec<u64> = ch.recv(); r.get(0) }
            fn main() -> u64 { let mut m = Map<u64, Vec<u64>>.new(); m.set(1, mkv(7)); f(m) }"#,
            "MVS_MOVE_FROM_BORROW",
        ),
    ];
    for (idx, (src, code)) in reject_cases.iter().enumerate() {
        let m = axiom::parser::parse_module(src).unwrap();
        let rep = axiom::check::check_module(&m);
        assert!(
            rep.diagnostics.iter().any(|d| d.code == *code),
            "r3 reject case {idx}: expected {code}, got {:?}",
            rep.diagnostics
        );
    }

    let dir = std::env::temp_dir().join(format!("axiom-r3-repros-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // 2. Review B P1: diverging match arms across f64 (nested + tail + let), struct, and i64
    let div_cases: &[(&str, &str, &str, &str)] = &[
        (
            "ie2",
            r#"module repro
fn f(x: u64) -> f64 { let y = match x { 0 => 1.5, _ => match x { 3 => if x > 5 { return 9.5; } else { return 8.5; }, _ => if x > 5 { return 7.5; } else { return 6.5; }, }, }; y }
fn main() -> f64 { f(0) + f(3) + f(9) }"#,
            "=> 17.5",
            "[Axiom Native] 17.5",
        ),
        (
            "ie4",
            r#"module repro
fn f(x: u64) -> f64 { match x { 0 => 1.5, _ => if x > 5 { return 9.5; } else { return 8.5; }, } }
fn main() -> f64 { f(0) }"#,
            "=> 1.5",
            "[Axiom Native] 1.5",
        ),
        (
            "md1",
            r#"module repro
fn f(x: u64) -> f64 { let y = match x { 0 => 1.5, _ => if x > 5 { return 9.5; } else { return 8.5; }, }; y + 0.25 }
fn main() -> f64 { f(0) }"#,
            "=> 1.75",
            "[Axiom Native] 1.75",
        ),
        (
            "md3",
            r#"module repro
struct P { a: u64, b: f64, c: str }
fn f(x: u64) -> u64 { let y = match x { 0 => new P { a: 3, b: 1.5, c: "xy" }, _ => if x > 5 { return 99; } else { return 98; }, }; y.a * 10 + Str.len(y.c) }
fn main() -> u64 { f(0) * 10000 + f(1) * 100 + f(9) }"#,
            "=> 329899",
            "[Axiom Native] 329899",
        ),
        (
            "md5",
            r#"module repro
fn f(x: u64) -> u64 uses { Console } { let i: i64 = -4; let y = match x { 0 => i, _ => if x > 5 { return 99; } else { return 98; }, }; Console.print(f"{y}"); if y < 0 { 1 } else { 2 } }
fn main() -> u64 uses { Console } { f(0) * 10000 + f(1) * 100 + f(9) }"#,
            "=> 19899",
            "[Axiom Native] 19899",
        ),
        // Review B R4 P1: symmetric branch type join (literal arm first vs i64 arm first, match & if, leading diverging arm)
        (
            "so_join",
            r#"module repro
enum E { A { v: i64 }, B, }
fn m_lit_first(x: u64, i: i64) -> u64 { let y = match x { 0 => 0, _ => i, }; if y < 0 { 1 } else { 2 } }
fn m_i64_first(x: u64, i: i64) -> u64 { let y = match x { 1 => i, _ => 0, }; if y < 0 { 1 } else { 2 } }
fn m_div_first(x: u64, i: i64) -> u64 { let y = match x { 0 => if i > 5 { return 9; } else { return 8; }, 1 => 0, _ => i, }; if y < 0 { 1 } else { 2 } }
fn m_enum_i64(e: E) -> u64 { let s = match e { E.B => 0, E.A as a => a.v, }; if s < 0 { 1 } else { 2 } }
fn m_sdiv(k: u64, d: i64) -> u64 { let s = match k { 0 => 0, _ => d, }; let q: i64 = s / 2; if q == -2 { 1 } else { 2 } }
fn if_both_orders(k: u64, d: i64) -> u64 { let s = if k == 0 { 0 } else { d }; let r = if k == 0 { d } else { 0 }; if s < 0 && r == 0 { 1 } else { 2 } }
fn main() -> u64 {
    let d: i64 = -4;
    m_lit_first(1, d) * 100000 + m_i64_first(1, d) * 10000 + m_div_first(5, d) * 1000 + m_enum_i64(new E.A { v: d }) * 100 + m_sdiv(5, d) * 10 + if_both_orders(5, d)
}"#,
            "=> 111111",
            "[Axiom Native] 111111",
        ),
        // Review A R4: fresh owned `ch.send(mk(4))` & `ch.send(take mk(4))` (`k5`/`k6`) remain accepted
        (
            "send_fresh",
            r#"module repro
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn mk(i: u64) -> Guard uses { Console } { new Guard { id: i } }
fn main() -> u64 uses { Console, Task } {
    let ch = Channel<Guard>.new();
    ch.send(mk(4));
    ch.send(take mk(5));
    let a: Guard = ch.recv();
    let b: Guard = ch.recv();
    a.id * 10 + b.id
}"#,
            "=> 45",
            "[Axiom Native] 45",
        ),
    ];
    for (tag, src, jit_suffix, llvm_suffix) in div_cases {
        let p = dir.join(format!("{tag}.ax"));
        fs::write(&p, src).unwrap();
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let j = Command::new(env!("CARGO_BIN_EXE_axiom"))
                .env("TMPDIR", &dir)
                .args(["run", p.to_str().unwrap(), "--jit"])
                .output()
                .unwrap();
            assert!(j.status.success(), "{tag} jit failed: {:?}", j);
            let js = String::from_utf8_lossy(&j.stdout);
            assert!(js.trim_end().ends_with(jit_suffix), "{tag} jit:\n{js}");
        }
        #[cfg(not(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        )))]
        let _ = jit_suffix;
        let bin = dir.join(format!("{tag}_bin"));
        let b = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args([
                "build",
                p.to_str().unwrap(),
                "--target",
                "native",
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(b.status.success(), "{tag} llvm build failed: {:?}", b);
        let l = Command::new(&bin).output().unwrap();
        assert!(l.status.success(), "{tag} llvm run failed: {:?}", l);
        let ls = String::from_utf8_lossy(&l.stdout);
        assert!(ls.trim_end().ends_with(llvm_suffix), "{tag} llvm:\n{ls}");
    }

    // 3. Review A P0: container reads in `if`/`match` arms (borrowed, mixed, direct arg, loop)
    //    never free container elements AND still drop fresh-owner branches with zero leak.
    assert_all_backends_trace(
        "r3_container_arms",
        r#"
module r3_arms
fn mkv(i: u64) -> Vec<u64> { let mut v = Vec.new(); v.push(i); v }
fn peekv(v: Vec<u64>) -> u64 { v.get(0) }
fn f_t3(m: Map<u64, Vec<u64>>, c: bool) -> u64 { let a = if c { m.get(1) } else { mkv(2) }; peekv(a) }
fn f_t4(m: Map<u64, Vec<u64>>, c: bool) -> u64 { peekv(if c { m.get(1) } else { mkv(2) }) }
fn f_c3(m: Map<u64, Vec<u64>>, c: bool) -> u64 { let a = if c { m.get(1) } else { m.get(1) }; peekv(a) }
fn f_c4(m: Map<u64, Vec<u64>>) -> u64 { let a = if m.has(1) { m.get(1) } else { Vec.new() }; peekv(a) }
fn f_b4(m: Map<u64, Vec<u64>>, k: u64) -> u64 { let a = match k { 0 => m.get(1), _ => mkv(2) }; peekv(a) }
fn main() -> u64 uses { Console, Mem } {
    let mut m = Map<u64, Vec<u64>>.new();
    m.set(1, mkv(7));
    let r1 = f_t3(m, true) + f_t3(m, true);
    let r2 = f_t4(m, true) + f_t4(m, true);
    let r3 = f_c3(m, true) + f_c3(m, false);
    let r4 = f_c4(m) + f_c4(m);
    let r5 = f_b4(m, 0) + f_b4(m, 0);
    let mut r6: u64 = 0;
    let base = Mem.live_allocs();
    for i in 0..3 {
        let a = if i > 0 { m.get(1) } else { mkv(2) };
        r6 = r6 + peekv(a);
    }
    let r7 = f_t3(m, false) + f_t4(m, false) + f_b4(m, 1);
    let leaked = Mem.live_allocs() - base;
    Console.print("live", leaked);
    r1 + r2 + r3 + r4 + r5 + r6 + r7
}
"#,
        &["live 0"],
        "92",
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn borrowed_vector_elements_and_fresh_branch_results_drop_once() {
    let soa_src = r#"
module r3_soa_drop
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn peek(g: Guard) -> u64 uses { Console } { Console.print("peek", g.id); g.id }
fn mk(i: u64) -> Guard uses { Console } { Console.print("mk", i); new Guard { id: i } }
fn total(v: Vec<Guard>) -> u64 uses { Console } { peek(v.get(0)) }
fn g6_case(use_vec: bool) -> u64 uses { Console } {
    let mut v = Vec<Guard>.new();
    if use_vec { v.push(mk(10)); }
    let a = if v.len() > 0 { v.get(0) } else { mk(30) };
    a.id
}
fn main() -> u64 uses { Console } {
    let mut v = Vec<Guard>.new();
    v.push(mk(1));
    let r = peek(v.get(0));
    Console.print("mid");
    let r2 = r + peek(v.get(0)) + total(v);
    let a = v.get(0);
    let b = v.get(0);
    let r3 = g6_case(true) + g6_case(false);
    r2 + a.id + b.id + r3
}
"#;
    assert_all_backends_trace(
        "soa_drop",
        soa_src,
        &[
            "mk 1", "peek 1", "mid", "peek 1", "peek 1", "mk 10", "drop 10", "mk 30", "drop 30",
            "drop 1",
        ],
        "45",
    );
}

fn check_cleanup(source: &str, events: &[&str], result: u64) {
    for args in engines::ALL {
        let (out, _) = support::cli(source, args, 0);
        let actual: Vec<_> = out
            .lines()
            .filter(|line| {
                line.starts_with("drop ") || line.starts_with("use ") || line.starts_with("after ")
            })
            .collect();
        assert_eq!(actual, events, "{args:?}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {result}")),
            "{args:?}\n{out}"
        );
    }
}

#[test]
fn a_returned_union_drops_only_the_active_resource_after_use() {
    let source = r#"module resource
enum E { A { x: Vec<u64> }, B }
enum F { A { x: u64 }, B }
fn make(owned: bool) -> E | F {
    if !owned { return new F.A { x: 7 }; }
    let v = [42];
    new E.A { x: v }
}
fn forward(take value: E | F) -> E | F { value }
fn work(owned: bool) -> u64 {
    let raw = make(owned);
    let v = forward(take raw);
    match v { E.A as a => a.x.get(0), F.A as b => b.x, _ => 0 }
}
fn main() -> u64 uses { Console, Mem } {
    let live = Mem.live_allocs();
    let freed = Mem.freed_allocs();
    let a = work(true);
    Console.print("after", a, Mem.live_allocs() - live, Mem.freed_allocs() - freed);
    let b = work(false);
    Console.print("after", b, Mem.live_allocs() - live, Mem.freed_allocs() - freed);
    a + b
}
"#;
    check_cleanup(source, &["after 42 0 1", "after 7 0 1"], 49);
}

#[test]
fn a_returned_map_union_drops_vectors_only_for_the_nested_map() {
    let source = r#"module resource
fn make(n: u64) -> Map<u64, u64> | Map<u64, Vec<u64>> {
    if n == 0 {
        let mut a = Map<u64, u64>.new();
        a.set(1, 10);
        return a;
    }
    let mut b = Map<u64, Vec<u64>>.new();
    let row = [22];
    b.set(1, row);
    b
}
fn work(n: u64) -> u64 { let v = make(n); 1 }
fn main() -> u64 uses { Console, Mem } {
    let live = Mem.live_allocs();
    let a = work(0);
    Console.print("after", a, Mem.live_allocs() - live);
    let b = work(1);
    Console.print("after", b, Mem.live_allocs() - live);
    a + b
}
"#;
    check_cleanup(source, &["after 1 0", "after 1 0"], 2);
}

#[test]
fn a_returned_vector_union_runs_the_active_element_destructor() {
    let source = r#"module resource
struct ResA { id: u64 }
struct ResB { id: u64 }
impl Drop for ResA { fn drop(self) uses { Console } { Console.print("drop A", self.id); } }
impl Drop for ResB { fn drop(self) uses { Console } { Console.print("drop B", self.id); } }
fn make(n: u64) -> Vec<ResA> | Vec<ResB> uses { Console } {
    if n == 0 { return [new ResA { id: 10 }]; }
    [new ResB { id: 22 }]
}
fn work(n: u64) uses { Console } {
    let v = make(n);
    Console.print("use", n);
}
fn main() -> u64 uses { Console, Mem } {
    let live = Mem.live_allocs();
    work(0);
    Console.print("after", Mem.live_allocs() - live);
    work(1);
    Mem.live_allocs() - live
}
"#;
    check_cleanup(
        source,
        &["use 0", "drop A 10", "after 0", "use 1", "drop B 22"],
        0,
    );
}

#[test]
fn a_returned_vector_union_drops_the_row_inside_each_struct() {
    let source = r#"module resource
struct A { x: Vec<u64> }
struct B { y: Vec<u64> }
fn make(n: u64) -> Vec<A> | Vec<B> {
    if n == 0 {
        let row = [10];
        let a = new A { x: row };
        return [a];
    }
    let row = [22];
    let b = new B { y: row };
    [b]
}
fn work(n: u64) -> u64 { let v = make(n); 1 }
fn main() -> u64 uses { Mem } {
    let live = Mem.live_allocs();
    let n = work(0) + work(1);
    n + (Mem.live_allocs() - live) * 100
}
"#;
    check_cleanup(source, &[], 2);
}

#[test]
fn a_vector_literal_releases_the_row_of_a_named_struct() {
    let source = r#"module row_holder
struct A { x: Vec<u64> }
fn work() -> u64 {
    let row = [10];
    let a = new A { x: row };
    let v = [a];
    v[0].x.get(0)
}
fn main() -> u64 uses { Mem } {
    let live = Mem.live_allocs();
    let n = work();
    n + (Mem.live_allocs() - live) * 100
}
"#;
    check_cleanup(source, &[], 10);
}

#[test]
fn replacing_a_struct_keeps_its_saved_row_readable_and_releases_both_rows() {
    for (read, replace) in [
        ("v[0]", "v.set(0, new A { x: [22] });"),
        ("v.get(0)", "v[0] = new A { x: [22] };"),
    ] {
        let source = format!(
            "module row_holder
struct A {{ x: Vec<u64> }}
fn work() uses {{ Console }} {{
    let row = [10];
    let a = new A {{ x: row }};
    let mut v = [a];
    let saved = {read};
    {replace}
    Console.print(\"use\", saved.x.get(0), v[0].x.get(0));
}}
fn main() -> u64 uses {{ Console, Mem }} {{
    let live = Mem.live_allocs();
    work();
    Mem.live_allocs() - live
}}"
        );
        check_cleanup(&source, &["use 10 22"], 0);
    }
}

#[test]
fn result_question_mark_cleans_up_local_and_taken_resources() {
    let source = r#"module cleanup
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn read(ok: bool) -> Result<u64, u64> {
    if ok { return Ok(40); }
    Err(17)
}
fn work(take g: Guard, ok: bool) -> Result<u64, u64> uses { Console } {
    let doc = Json.parse("{\"x\":2}");
    let local = new Guard { id: g.id + 1 };
    let n = read(ok)?;
    Console.print("use", local.id);
    Ok(n + doc.len())
}
fn score(id: u64, ok: bool) -> u64 uses { Console } {
    let g = new Guard { id: id };
    match work(take g, ok) { Ok(n) => n, Err(e) => e + 100 }
}
fn main() -> u64 uses { Console, Mem } {
    let live = Mem.live_allocs();
    let freed = Mem.freed_allocs();
    let a = score(1, false);
    Console.print("after", a, Mem.live_allocs() - live, Mem.freed_allocs() - freed);
    let b = score(3, true);
    Console.print("after", b, Mem.live_allocs() - live, Mem.freed_allocs() - freed);
    a + b
}
"#;
    check_cleanup(
        source,
        &[
            "drop 2",
            "drop 1",
            "after 117 0 1",
            "use 4",
            "drop 4",
            "drop 3",
            "after 41 0 2",
        ],
        158,
    );
}

#[test]
fn option_question_mark_in_expression_drops_vector_elements_on_both_paths() {
    let source = r#"module cleanup
struct Token { id: u64, rank: u64 }
impl Drop for Token { fn drop(self) uses { Console } { Console.print("drop", self.id, self.rank); } }
fn read(ok: bool) -> Option<u64> {
    if ok { return Some(40); }
    None
}
fn work(id: u64, ok: bool) -> Option<u64> uses { Console } {
    let mut v = Vec<Token>.new();
    v.push(new Token { id: id, rank: 2 });
    v.push(new Token { id: id + 1, rank: 3 });
    let n = v[0].rank + read(ok)?;
    Console.print("use", n);
    Some(n)
}
fn score(id: u64, ok: bool) -> u64 uses { Console } {
    match work(id, ok) { Some(n) => n, None => 17 }
}
fn main() -> u64 uses { Console, Mem } {
    let live = Mem.live_allocs();
    let a = score(1, false);
    Console.print("after", a, Mem.live_allocs() - live);
    let b = score(3, true);
    Console.print("after", b, Mem.live_allocs() - live);
    a + b
}
"#;
    check_cleanup(
        source,
        &[
            "drop 1 2",
            "drop 2 3",
            "after 17 0",
            "use 42",
            "drop 3 2",
            "drop 4 3",
            "after 42 0",
        ],
        59,
    );
}

#[test]
fn question_mark_transfers_the_error_and_drops_the_success_payload_locally() {
    let source = r#"module owned_try
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn get(ok: bool) -> Result<Guard, Guard> {
    if ok { return Ok(new Guard { id: 7 }); }
    Err(new Guard { id: 8 })
}
fn forward(ok: bool) -> Result<u64, Guard> uses { Console } {
    let local = new Guard { id: 1 };
    let value = get(ok)?;
    Console.print("use", value.id);
    Ok(value.id + local.id)
}
fn use_err(e: Guard) -> u64 uses { Console } { Console.print("use", e.id); e.id + 100 }
fn score(ok: bool) -> u64 uses { Console } {
    match forward(ok) { Ok(n) => n, Err(e) => use_err(e) }
}
fn main() -> u64 uses { Console } {
    let a = score(false);
    let b = score(true);
    a + b
}
"#;
    check_cleanup(
        source,
        &["drop 1", "use 8", "drop 8", "use 7", "drop 7", "drop 1"],
        116,
    );
}
