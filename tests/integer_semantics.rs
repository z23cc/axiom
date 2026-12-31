#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use crate::support;

fn check(body: &str, expected: Result<&str, &str>) {
    let source = format!("module arithmetic\n{body}");
    for (args, failure) in [
        (&["run"][..], 1),
        (&["run", "--jit"], 1),
        (&["build", "--fast", "-o", "./app", "--run"], 101),
        #[cfg(target_os = "linux")]
        (
            &["build", "--target", "x86_64-fast", "-o", "./app", "--run"],
            101,
        ),
        (&["build", "-o", "./app", "--run"], 101),
    ] {
        let (out, err) = support::cli(&source, args, if expected.is_ok() { 0 } else { failure });
        match expected {
            Ok(value) => assert!(
                out.trim_end().ends_with(&format!(" {value}")),
                "{args:?} {body}: {out} {err}"
            ),
            Err(fault) => assert!(
                format!("{out}{err}").contains(fault),
                "{args:?} {body}: {out} {err}"
            ),
        }
    }
}

#[test]
fn checked_operations_preserve_faults() {
    for (expr, fault) in [
        ("18446744073709551615 + 1", "overflow"),
        ("x + 1", "overflow"),
        ("1 - x", "underflow"),
        ("x * 2", "overflow"),
        ("x / (x - x)", "div"),
        ("x % (x - x)", "zero"),
    ] {
        let body = format!(
            "fn main() -> u64 {{ let mut v = Vec.new(); v.push(18446744073709551615); let x = v.get(0); {expr} }}"
        );
        check(&body, Err(fault));
    }
    check(
        "fn main() -> u64 { let mut v = Vec.new(); v.push(18446744073709551615); let unused = v.get(0) + 1; 42 }",
        Err("overflow"),
    );
}

#[test]
fn implicit_i64_literals_must_fit_the_signed_range() {
    for (literal, rejected) in [
        ("9223372036854775807", false),
        ("-9223372036854775808", false),
        ("-9223372036854775809", true),
        ("9223372036854775808", true),
        ("18446744073709551615", true),
    ] {
        for body in [
            format!("let x: i64 = {literal}; x"),
            format!("let mut x: i64 = 0; x = {literal}; x"),
            format!("id({literal})"),
            literal.to_owned(),
        ] {
            let source = format!(
                "module arithmetic fn id(x: i64) -> i64 {{ x }} fn main() -> i64 {{ {body} }}"
            );
            let module = axiom::parser::parse_module(&source).unwrap();
            let report = axiom::check::check_module(&module);
            assert_eq!(report.has_errors(), rejected, "{source}: {report:?}");
        }
    }
}

#[test]
fn wrapping_and_signed_boundaries() {
    for (expr, expected) in [
        ("x - 1", Err("overflow")),
        ("x * -1", Err("overflow")),
        ("-x", Ok("-9223372036854775808")),
        ("x / -1", Ok("-9223372036854775808")),
        ("x % -1", Ok("0")),
        ("x >> 65", Ok("-4611686018427387904")),
        ("x -% 1", Ok("9223372036854775807")),
    ] {
        check(
            &format!(
                "fn f(x: i64) -> i64 {{ {expr} }} fn main() -> i64 {{ f(-9223372036854775808) }}"
            ),
            expected,
        );
    }
    check("fn main() -> u64 { 18446744073709551615 +% 1 }", Ok("0"));
}

#[test]
fn from_bits_preserves_extrema_and_changes_signedness() {
    check(
        r#"
        fn pair(s: i64, u: u64) -> bool {
            U64.from_bits(s) == u && I64.from_bits(u) == s
                && I64.from_bits(U64.from_bits(s)) == s
                && U64.from_bits(I64.from_bits(u)) == u
        }
        fn high_bit(s: i64, u: u64) -> bool {
            let unsigned = U64.from_bits(s);
            let signed = I64.from_bits(u);
            unsigned > 0 && signed < 0 && (unsigned >> 63) == 1 && (signed >> 63) == -1
        }
        fn main() -> u64 {
            if !pair(0, 0) { return 1; }
            if !pair(9223372036854775807, 9223372036854775807) { return 2; }
            if !pair(-9223372036854775808, 9223372036854775808) { return 3; }
            if !pair(-1, 18446744073709551615) { return 4; }
            if !high_bit(-1, 9223372036854775808) { return 5; }
            if U64.from_bits(42) != 42 { return 6; }
            if I64.from_bits(18446744073709551615) != -1 { return 7; }
            U64.from_bits(-9223372036854775808)
        }"#,
        Ok("9223372036854775808"),
    );
}

#[test]
fn from_bits_requires_one_argument_of_the_opposite_integer_type() {
    for (target, result, valid, invalid) in [
        (
            "U64",
            "u64",
            "s",
            ["u", "true", "1.5", "9223372036854775808", "", "s, s"],
        ),
        ("I64", "i64", "u", ["s", "true", "1.5", "-1", "", "u, u"]),
    ] {
        for arg in std::iter::once(valid).chain(invalid) {
            let source = format!(
                "module bits fn convert(s: i64, u: u64) -> {result} {{ {target}.from_bits({arg}) }}"
            );
            let module = axiom::parser::parse_module(&source).unwrap();
            let report = axiom::check::check_module(&module);
            assert_eq!(report.has_errors(), arg != valid, "{source}: {report:?}");
        }
    }
}

#[test]
fn from_bits_llvm_uses_scalar_shifts_without_heap_or_runtime_calls() {
    let module = axiom::parser::parse_module(
        "module bits
         fn logical(x: i64) -> u64 { U64.from_bits(x) >> 1 }
         fn arithmetic(x: u64) -> i64 { I64.from_bits(x) >> 1 }",
    )
    .unwrap();
    let (ir, ..) = axiom::codegen_llvm::emit_llvm_ir(&module, &Default::default()).unwrap();
    for (name, shift) in [("logical", "lshr i64"), ("arithmetic", "ashr i64")] {
        let (_, rest) = ir
            .split_once(&format!("define i64 @axiom_fn_{name}("))
            .unwrap();
        let (body, _) = rest.split_once("\n}").unwrap();
        assert!(body.contains(shift), "{name}: {body}");
        assert!(!body.contains("call "), "{name}: {body}");
    }
}

#[test]
fn vec_add_preserves_overflow_and_wrap() {
    let body = r#"
fn plus(mut out: Vec<u64>, a: Vec<u64>, b: Vec<u64>, n: u64) -> u64 {
    let mut i: u64 = 0;
    while i < n {
        out.set(i, a.get(i) + b.get(i));
        i = i + 1;
    }
    out.get(0)
}
fn main() -> u64 {
    let mut a: Vec<u64> = Vec.new();
    let mut b: Vec<u64> = Vec.new();
    let mut out: Vec<u64> = Vec.new();
    let mut i: u64 = 0;
    while i < 8 {
        a.push(18446744073709551615);
        b.push(1);
        out.push(0);
        i = i + 1;
    }
    plus(mut out, a, b, 8)
}
"#;
    check(body, Err("overflow"));
    check(&body.replace(" + b.get", " +% b.get"), Ok("0"));
}

#[test]
fn checked_reductions_include_the_start_value_and_tail() {
    let body = r#"
fn sum(v: Vec<u64>, n: u64) -> u64 {
    let mut acc: u64 = 1;
    for i in 0..n { acc += v.get(i); }
    acc
}
fn main() -> u64 {
    let mut v = Vec.new();
    for i in 0..8 { v.push(2305843009213693951); }
    v.push(7);
    sum(v, 9)
}
"#;
    check(body, Err("overflow"));
    check(
        &body.replace("v.push(7)", "v.push(6)"),
        Ok("18446744073709551615"),
    );
    check(&body.replace("acc +=", "acc -="), Err("underflow"));
    check(&body.replace("acc +=", "acc +%="), Ok("0"));
}

#[test]
fn empty_loop_and_untaken_branch_cannot_speculate_faults() {
    check(
        r#"
fn choose(x: u64, n: u64) -> u64 {
    let mut acc: u64 = 42;
    for i in 0..n { acc +%= x * 2; }
    if x == 0 { x + 1 } else { acc }
}
fn main() -> u64 { choose(18446744073709551615, 0) }
"#,
        Ok("42"),
    );
}

#[test]
fn cached_jit_arithmetic_fault_returns_to_the_same_host() {
    use axiom::codegen_arm64::JitValue;
    use axiom::codegen_x86_64::jit_run_native_entry;
    use axiom::jit_rt::JitError;
    let module = axiom::parser::parse_module(
        r#"module recover
        fn bad(x: u64) -> u64 { x + 1 }
        fn main() -> u64 { bad(18446744073709551615) }
        fn good() -> u64 { bad(41) }
    "#,
    )
    .unwrap();
    for _ in 0..2 {
        let err = jit_run_native_entry(&module, "main").expect_err("checked overflow");
        assert_eq!(err, JitError::Fault("arithmetic overflow".into()));
        assert_eq!(
            jit_run_native_entry(&module, "good").unwrap().value,
            JitValue::U64(42)
        );
    }
}

#[test]
fn vector_stream_preserves_final_index_and_skips_empty_ranges() {
    let body = r#"
fn sum(v: Vec<u64>, n: u64) -> u64 {
    let mut i: u64 = 1;
    let mut acc: u64 = 0;
    while i < n { acc = acc + v.get(i); i = i + 1; }
    acc + i
}
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1); v.push(2); v.push(3); v.push(4);
    sum(v, 4)
}
"#;
    check(body, Ok("13"));
    check(&body.replace("acc + v", "acc +% v"), Ok("13"));
    check(&body.replace("sum(v, 4)", "sum(v, 0)"), Ok("1"));
}

#[test]
fn unused_transitive_calls_keep_their_arithmetic_faults() {
    let body = r#"
fn divide(x: u64) -> u64 { 21 / x }
fn wrapper(x: u64) -> u64 { divide(x) }
fn discard(x: u64) -> u64 {
    let unused = wrapper(x);
    9
}
fn main() -> u64 { discard(0) }
"#;
    check(body, Err("div"));
    check(&body.replace("discard(0)", "discard(3)"), Ok("9"));
}
