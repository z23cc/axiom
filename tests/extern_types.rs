//! The C types of an `extern fn`.
use crate::engines;
use crate::support;

use axiom::codegen_llvm::{cached_runtime_archive_path, emit_llvm_ir};
use axiom::parser::parse_module;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use support::{cli, process};

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
const FAST: &[&str] = &["build", "--fast", "-o", "./prog", "--run"];
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
const JIT: &[&str] = &["run", "--jit"];

/// `dprintf` has no buffer that a fault could lose.
const C_HEADER: &str = "
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
";

fn folder(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("axiom-extern-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    root
}

fn clang(root: &Path, args: &[&str]) {
    let homebrew = "/opt/homebrew/opt/llvm/bin/clang";
    let mut command = Command::new(if Path::new(homebrew).exists() {
        homebrew
    } else {
        "clang"
    });
    command.args(["-O2", "-w"]).args(args);
    let (status, _, err) = process::run(command, root);
    assert!(status.success(), "{args:?}\n{err}");
}

/// Build `./prog` from `prog.ll` and a C file.
fn link(root: &Path, c: &str) {
    fs::write(root.join("c.c"), c).unwrap();
    let runtime = cached_runtime_archive_path().unwrap();
    let mut args = vec!["prog.ll", "c.c", runtime.to_str().unwrap(), "-o", "prog"];
    if cfg!(target_os = "linux") {
        args.extend(["-lm", "-lpthread"]);
    }
    clang(root, &args);
}

#[test]
fn an_extern_fn_gets_and_gives_its_c_types() {
    // Both a C program and an Axiom program run these calls.
    const CALLS: &[&str] = &[
        "show_u(sanitize(r_u8(-1)))",
        "show_u(sanitize(r_u8(-256)))",
        "show_u(sanitize(r_u16(-1)))",
        "show_u(sanitize(r_u16(-65536)))",
        "show_u(sanitize(r_u32(-1)))",
        "show_u(sanitize(r_u32(-4294967296)))",
        "show_i(sanitize(r_i32(-1)))",
        "show_i(sanitize(r_i32(2147483647)))",
        "show_i(sanitize(r_i32(2147483648)))",
        "show_i(sanitize(r_i32(-4294967296)))",
        "show_b(sanitize(r_bool(-1)))",
        "show_b(sanitize(r_bool(-2)))",
        "show_f(sanitize(r_f32(0.1)))",
        "show_f(sanitize(r_f32(-16777217.0)))",
        "show_u(sanitize(p_u8(255)))",
        "show_u(sanitize(p_u16(65535)))",
        "show_u(sanitize(p_u32(4294967295)))",
        "show_i(sanitize(p_i32(-1)))",
        "show_i(sanitize(p_i32(-2147483648)))",
        "show_i(sanitize(p_i32(2147483647)))",
        "show_u(sanitize(p_bool(true, false)))",
        "show_u(sanitize(p_bool(false, true)))",
        "show_f(sanitize(p_f32(0.1, 16777217.0)))",
        "show_i(sanitize(alias(-1, 0.1, 255)))",
        "ints(-1, 255, 65535, 4294967295, -7, 200, 60000, 3000000000, -9, 254, 65534, true, -11, 253, false, true, 4294967294, -13)",
        "floats(1.1, -2, 3.3, 250, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.7, -13)",
    ];
    const DECLS: &str = "module m
type Code = i32 where self != 5;
type Half = f32;
type Byte = u8;
extern fn show_u(x: u64) -> unit;
extern fn show_i(x: i64) -> unit;
extern fn show_b(x: bool) -> unit;
extern fn show_f(x: f64) -> unit;
extern fn r_u8(x: i64) -> u8;
extern fn r_u16(x: i64) -> u16;
extern fn r_u32(x: i64) -> u32;
extern fn r_i32(x: i64) -> i32;
extern fn r_bool(x: i64) -> bool;
extern fn r_f32(x: f64) -> f32;
extern fn p_u8(x: u8) -> u64;
extern fn p_u16(x: u16) -> u64;
extern fn p_u32(x: u32) -> u64;
extern fn p_i32(x: i32) -> i64;
extern fn p_bool(a: bool, b: bool) -> u64;
extern fn p_f32(a: f32, b: f32) -> f64;
extern fn alias(a: Code, b: Half, c: Byte) -> Code;
extern fn ints(a: i32, b: u8, c: u16, d: u32, e: i32, f: u8, g: u16, h: u32, i: i32, j: u8, k: u16, l: bool, m: i64, n: u8, o: bool, p: bool, q: u32, r: i32) -> unit;
extern fn floats(a: f32, b: i32, c: f64, d: u8, e: f32, f: f32, g: f32, h: f32, i: f32, j: f32, k: f32, l: f32, m: f64, n: f32, o: i32) -> unit;";
    const C: &str = r#"
#define sanitize(x) (x)
void show_u(uint64_t x) { dprintf(1, "%llu\n", (unsigned long long)x); }
void show_i(int64_t x) { dprintf(1, "%lld\n", (long long)x); }
void show_b(bool x) { dprintf(1, "%d\n", x); }
void show_f(double x) { dprintf(1, "%a\n", x); }
uint8_t r_u8(int64_t x) { return (uint8_t)x; }
uint16_t r_u16(int64_t x) { return (uint16_t)x; }
uint32_t r_u32(int64_t x) { return (uint32_t)x; }
int32_t r_i32(int64_t x) { return (int32_t)x; }
bool r_bool(int64_t x) { return x & 1; }
float r_f32(double x) { return (float)x; }
uint64_t p_u8(uint8_t x) { return x; }
uint64_t p_u16(uint16_t x) { return x; }
uint64_t p_u32(uint32_t x) { return x; }
int64_t p_i32(int32_t x) { return x; }
uint64_t p_bool(bool a, bool b) { return a * 10 + b; }
double p_f32(float a, float b) { return (double)a + (double)b; }
int32_t alias(int32_t a, float b, uint8_t c) { return a - (int32_t)(b * 1000) - c; }
void ints(int32_t a, uint8_t b, uint16_t c, uint32_t d, int32_t e, uint8_t f, uint16_t g, uint32_t h, int32_t i, uint8_t j, uint16_t k, bool l, int64_t m, uint8_t n, bool o, bool p, uint32_t q, int32_t r) {
    dprintf(1, "%d %u %u %u %d %u %u %u %d %u %u %d %lld %u %d %d %u %d\n", a, b, c, d, e, f, g, h, i, j, k, l, (long long)m, n, o, p, q, r);
}
void floats(float a, int32_t b, double c, uint8_t d, float e, float f, float g, float h, float i, float j, float k, float l, double m, float n, int32_t o) {
    dprintf(1, "%a %d %a %u %a %a %a %a %a %a %a %a %a %a %d\n", a, b, c, d, e, f, g, h, i, j, k, l, m, n, o);
}
"#;
    let root = folder("types");
    let calls = CALLS.join(";\n") + ";";
    let c = format!("{C_HEADER}{C}");
    fs::write(
        root.join("reference.c"),
        format!("{c}int main(void) {{ {calls} }}"),
    )
    .unwrap();
    clang(&root, &["reference.c", "-o", "reference"]);
    let (_, expected, _) = process::run(Command::new("./reference"), &root);
    assert_eq!(expected.lines().count(), CALLS.len(), "{expected}");

    let source = format!("{DECLS}\nfn main() -> u64 uses {{ Ffi }} {{ {calls} 0 }}");
    fs::write(root.join("main.ax"), &source).unwrap();
    let mut build = Command::new(env!("CARGO_BIN_EXE_axiom"));
    build.args(["build", "main.ax", "-o", "prog", "--emit-llvm"]);
    // Its own link does not know the C file, and fails.
    let (_, out, err) = process::run(build, &root);
    assert!(root.join("prog.ll").exists(), "{source}\n{out}\n{err}");
    link(&root, &c);
    let (status, out, err) = process::run(Command::new("./prog"), &root);
    fs::remove_dir_all(root).unwrap();
    let expected = expected.lines().chain(["[Axiom Native] 0"]);
    for (i, (out, expected)) in out.lines().zip(expected.clone()).enumerate() {
        assert_eq!(out, expected, "{}", CALLS.get(i).unwrap_or(&"the end"));
    }
    assert_eq!(out.lines().count(), expected.count(), "{status}\n{err}");
}

#[test]
fn an_argument_that_does_not_fit_its_c_type_is_an_overflow() {
    const SOURCE: &str = "module m
extern fn bits() -> u64;
extern fn unsigned_value() -> u64;
extern fn signed_value() -> i64;
extern fn last() -> u64;
extern fn take_u8(x: u8, y: u64) -> unit;
extern fn take_u16(x: u16, y: u64) -> unit;
extern fn take_u32(x: u32, y: u64) -> unit;
extern fn take_i32(x: i32, y: u64) -> unit;
fn main() -> u64 uses { Ffi } {
    let bits = sanitize(bits());
    if bits == 8 { take_u8(sanitize(unsigned_value()), sanitize(last())); }
    if bits == 16 { take_u16(sanitize(unsigned_value()), sanitize(last())); }
    if bits == 32 { take_u32(sanitize(unsigned_value()), sanitize(last())); }
    if bits == 31 { take_i32(sanitize(signed_value()), sanitize(last())); }
    if bits == 63 { take_i32(sanitize(unsigned_value()), sanitize(last())); }
    0
}";
    const C: &str = r#"
uint64_t bits(void) { return strtoull(getenv("BITS"), 0, 10); }
uint64_t unsigned_value(void) { return strtoull(getenv("VALUE"), 0, 10); }
int64_t signed_value(void) { return strtoll(getenv("VALUE"), 0, 10); }
uint64_t last(void) { dprintf(1, "last argument\n"); return 1; }
void take_u8(uint8_t x, uint64_t y) { dprintf(1, "C got %u\n", x); }
void take_u16(uint16_t x, uint64_t y) { dprintf(1, "C got %u\n", x); }
void take_u32(uint32_t x, uint64_t y) { dprintf(1, "C got %u\n", x); }
void take_i32(int32_t x, uint64_t y) { dprintf(1, "C got %d\n", x); }
"#;
    let root = folder("fault");
    // `axiom build` refuses the program: a proof does not know what C returns.
    let module = parse_module(SOURCE).unwrap();
    let (ir, ..) = emit_llvm_ir(&module, &Default::default()).unwrap();
    fs::write(root.join("prog.ll"), ir).unwrap();
    link(&root, &format!("{C_HEADER}{C}"));
    let run = |bits: &str, value: &str| {
        let mut command = Command::new("./prog");
        command.env("BITS", bits).env("VALUE", value);
        let (status, out, err) = process::run(command, &root);
        (status.code(), out, err)
    };
    for (bits, fit, too_large) in [
        ("8", ["0", "255"], ["256", "18446744073709551615"]),
        ("16", ["0", "65535"], ["65536", "18446744073709551615"]),
        (
            "32",
            ["0", "4294967295"],
            ["4294967296", "18446744073709551615"],
        ),
        (
            "31",
            ["-2147483648", "2147483647"],
            ["-2147483649", "2147483648"],
        ),
        (
            "31",
            ["-1", "0"],
            ["-9223372036854775808", "9223372036854775807"],
        ),
        // A `u64` for an `i32`.
        (
            "63",
            ["0", "2147483647"],
            ["2147483648", "18446744073709551615"],
        ),
    ] {
        for value in fit {
            let (code, out, err) = run(bits, value);
            let expected = format!("last argument\nC got {value}\n[Axiom Native] 0\n");
            assert_eq!((code, out), (Some(0), expected), "{bits}: {value}\n{err}");
        }
        for value in too_large {
            let (code, out, err) = run(bits, value);
            assert_eq!(
                (code, out.as_str()),
                (Some(101), "last argument\n"),
                "{bits}: {value}\n{err}"
            );
            assert!(
                err.contains("arithmetic overflow"),
                "{bits}: {value}\n{err}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// The fault of a program that `--fast` builds without `check`, which refuses most of them.
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn fast_fault(source: &str) -> String {
    #[cfg(target_arch = "aarch64")]
    use axiom::codegen_arm64::compile_to_arm64_fast_linked as compile;
    #[cfg(target_arch = "x86_64")]
    use axiom::codegen_x86_64::compile_to_x86_64_fast_linked as compile;
    let root = folder("fast");
    compile(&parse_module(source).unwrap(), &root.join("prog")).unwrap();
    let (status, out, err) = process::run(Command::new("./prog"), &root);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(status.code(), Some(101), "{source}\n{out}\n{err}");
    err
}

#[test]
fn an_extern_call_runs_the_function_of_c_and_not_a_builtin_of_clang() {
    // Clang computes `abs` of a constant right, so the value comes through a parameter.
    let abs = "module m
extern fn abs(x: i32) -> i32;
fn f(x: i32) -> i64 uses { Ffi } { sanitize(abs(x)) }
fn main() -> i64 uses { Ffi } { f(-2147483648) }";
    let byte = "module m
extern fn abs(x: i32) -> u8;
fn main() -> u64 uses { Ffi } { sanitize(abs(-300)) }";
    // 1 and 0 are the only values of a `bool` in C.
    let truth = "module m
extern fn abs(x: i32) -> bool;
fn main() -> u64 uses { Ffi } {
    let yes = sanitize(abs(-1)); let no = sanitize(abs(0));
    if no { 1 } else { if yes { if yes == true && no == false && !no { 2 } else { 3 } } else { 4 } }
}";
    let order = "module m
extern fn strcasecmp(a: str, b: str) -> i32;
fn main() -> i64 uses { Ffi } { sanitize(strcasecmp(\"a\", \"b\")) }";
    // `bindgen` writes such a method for each function of a handle.
    let method = "module m
extern fn abs(x: i32) -> i32;
struct DbT { base: i64 }
impl DbT { fn get(self, key: i32) -> Tainted<i32> uses { Ffi } { abs(key) } }
fn main() -> i64 uses { Ffi } { let db = new DbT { base: 40 }; db.base + sanitize(db.get(-2147483648)) }";
    // The JIT can only call the runtime, and the interpreter has no `strcasecmp`.
    let mut with_abs = engines::ALL.to_vec();
    with_abs.retain(|args| !args.contains(&"--jit"));
    let native = &engines::ALL[engines::ALL.len() - 1..];
    engines::runs(abs, &with_abs, "-2147483648");
    engines::runs(byte, &with_abs, "44");
    engines::runs(truth, &with_abs, "2");
    engines::runs(method, &with_abs, "-2147483608");
    engines::runs(order, native, "-1");
    // C reads the bits of a whole word: these are -1 and -10.
    for (word, value) in [
        ("18446744073709551615", "1"),
        ("18446744073709551606", "10"),
    ] {
        let labs = format!(
            "module m
extern fn labs(x: i64) -> i64;
fn f(x: u64) -> i64 uses {{ Ffi }} {{ sanitize(labs(I64.from_bits(x))) }}
fn main() -> i64 uses {{ Ffi }} {{ f({word}) }}"
        );
        engines::runs(&labs, &with_abs, value);
        let mixed = labs.replace("I64.from_bits(x)", "x");
        engines::no_check(&mixed, "SIGN_MISMATCH", "`x` has the type u64");
    }
}

#[test]
fn the_interpreter_checks_that_an_argument_fits_its_c_type() {
    use axiom::runtime::interpreter::{Interpreter, RuntimeFault};

    for (param, ty, x, fits) in [
        ("i32", "i64", "2147483647", true),
        ("i32", "i64", "5000000000", false),
        ("i32", "i64", "-2147483649", false),
        ("i32", "u64", "2147483648", false),
        ("u8", "u64", "255", true),
        ("u8", "u64", "256", false),
    ] {
        // `axiom run` refuses most of these programs before they start.
        let source = format!(
            "module m
extern fn abs(x: {param}) -> i32;
fn main() -> i64 uses {{ Ffi }} {{ let x: {ty} = {x}; sanitize(abs(x)) }}"
        );
        let module = parse_module(&source).unwrap();
        match Interpreter::new(&module, 1).call_fn("main", &mut []) {
            Ok(value) => {
                assert!(fits, "{source}\n{value:?}");
                assert_eq!(value.as_i128(), x.parse().ok(), "{source}");
            }
            Err(RuntimeFault::Overflow(_)) => assert!(!fits, "{source}"),
            Err(fault) => panic!("{source}\n{fault:?}"),
        }
    }
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn the_direct_back_ends_use_the_c_types() {
    use axiom::codegen_x86_64::jit_run_native;

    const WORD: i64 = 0x1122_3344_8586_8788;
    let abs = |ty: &str, x: &str| {
        format!(
            "module m
extern fn abs(x: i32) -> i32;
fn main() -> i64 uses {{ Ffi }} {{ let x: {ty} = {x}; sanitize(abs(x)) }}"
        )
    };
    for (x, value) in [
        ("-5", "5"),
        ("2147483647", "2147483647"),
        ("-2147483647", "2147483647"),
        ("-2147483648", "-2147483648"),
    ] {
        engines::runs(&abs("i64", x), &[FAST], value);
    }
    let byte = "module m
extern fn abs(x: i32) -> u8;
fn main() -> u64 uses { Ffi } { sanitize(abs(-300)) }";
    engines::runs(byte, &[FAST], "44");
    for (ty, x) in [
        ("i64", "2147483648"),
        ("i64", "-2147483649"),
        ("u64", "2147483648"),
        ("u64", "18446744073709551615"),
    ] {
        let err = fast_fault(&abs(ty, x));
        assert!(err.contains("arithmetic overflow"), "{ty} {x}\n{err}");
    }
    let strlen = "module m
extern fn strlen(s: str) -> u32;
fn main() -> u64 uses { Ffi } { sanitize(strlen(\"hello\")) }";
    engines::runs(strlen, &[FAST], "5");

    // C leaves the rest of the register undefined: here it has the rest of a larger number.
    for (ty, value) in [
        ("u8", i64::from(WORD as u8)),
        ("u16", i64::from(WORD as u16)),
        ("u32", i64::from(WORD as u32)),
        ("i32", i64::from(WORD as i32)),
    ] {
        let source = format!(
            "module m
extern fn labs(x: i64) -> {ty};
fn main() -> {} uses {{ Ffi }} {{ sanitize(labs(-{WORD})) }}",
            if ty == "i32" { "i64" } else { "u64" }
        );
        engines::runs(&source, &[FAST], &value.to_string());
    }

    // The JIT can only call the runtime.
    let length = format!(
        "module m
extern fn axiom_str_len(s: str) -> u8;
fn main() -> u64 uses {{ Ffi }} {{ sanitize(axiom_str_len(\"{}\")) }}",
        "x".repeat(300)
    );
    engines::runs(&length, &[JIT, FAST], "44");
    let text = |x: u64| {
        format!(
            "module m
extern fn axiom_u64_to_str(x: u8) -> str;
fn main() -> u64 uses {{ Ffi }} {{ let x: u64 = {x}; sanitize(axiom_u64_to_str(x)).len() }}"
        )
    };
    engines::runs(&text(255), &[JIT, FAST], "3");
    let err = fast_fault(&text(256));
    assert!(err.contains("arithmetic overflow"), "{err}");
    let err = jit_run_native(&parse_module(&text(256)).unwrap()).unwrap_err();
    assert!(err.to_string().contains("arithmetic overflow"), "{err}");
}

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[test]
fn the_direct_back_ends_refuse_an_f32() {
    for (x, result) in [("f32", "f64"), ("f64", "f32"), ("Half", "Half")] {
        let source = format!(
            "module m
type Half = f32;
extern fn fabsf(x: {x}) -> {result};
fn main() -> u64 uses {{ Ffi }} {{ if sanitize(fabsf(1.5)) > 1.0 {{ 1 }} else {{ 2 }} }}"
        );
        for args in [JIT, FAST] {
            let (_, err) = cli(&source, args, 1);
            assert!(
                err.contains("`fabsf` has an `f32`"),
                "{args:?}: {source}\n{err}"
            );
        }
    }
}

#[test]
fn an_extern_fn_takes_and_gives_no_struct_by_value() {
    const TYPES: &str = "module m
struct P { x: u64, y: u64 }
enum E { A { n: u64 }, B }
type Q = P;
";
    let externs = [
        ("p: P", "u64", "new P { x: 1, y: 2 }"),
        ("a: u64, p: P", "u64", "1, new P { x: 1, y: 2 }"),
        ("p: Q", "u64", "new P { x: 1, y: 2 }"),
        ("e: E", "u64", "new E.A { n: 4 }"),
        ("o: Option<u64>", "u64", "Some(4)"),
        ("t: (u64, u64)", "u64", "(1, 2)"),
        ("u: u64 | str", "u64", "4"),
        ("x: u64", "P", "4"),
        ("x: u64", "E", "4"),
        ("x: u64", "Option<u64>", "4"),
        ("x: u64", "u64 | str", "4"),
    ];
    let mut declared = TYPES.to_string();
    for (i, (params, result, args)) in externs.into_iter().enumerate() {
        declared += &format!("extern fn f{i}({params}) -> {result};\n");
        let source = format!(
            "{TYPES}extern fn labs({params}) -> {result};
fn main() -> u64 uses {{ Ffi }} {{ let r = labs({args}); 3 }}"
        );
        for args in engines::ALL.iter().filter(|args| **args != ["run"]) {
            let (_, err) = cli(&source, args, 1);
            assert!(
                err.contains("extern fn 'labs'") && err.contains("by value"),
                "{args:?}: {source}\n{err}"
            );
        }
    }
    // C has none of these functions, and nothing calls them.
    engines::agree(&format!("{declared}fn main() -> u64 {{ 3 }}"), 3);
}
