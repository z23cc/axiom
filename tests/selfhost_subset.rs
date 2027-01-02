//! The self-hosted compilers give a program the meaning that Stage-0 gives it, or refuse it.
//! "Stage 1" is `bootstrap/axiomc_self.ax`, "five files" is `bootstrap/axiomc.ax` with its imports.
use crate::support::process;
use crate::temp;

use axiom::codegen_llvm::{compile_to_native, link_llvm_ir_with_runtime};
use axiom::workspace::load_workspace;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use temp::{TempPath, temp_folder};

const ARM64: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
const X86_64: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));
/// `""` is `<in> <out.ll>`.
const BACKENDS: [&str; 4] = ["", "--wasm", "--arm64", "--x86_64"];
const SELF: &str = "[axiomc-self] error: ";
const FIVE: &str = "[axiomc stage-1] error: ";

/// The path of the compiler that Stage-0 builds from `source`. It stays in the target folder, and
/// the next run replaces it.
fn build(source: &str, name: &str) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(source);
    let workspace = load_workspace(&source).unwrap();
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let own = folder.join(format!("{name}-{}", std::process::id()));
    compile_to_native(&workspace.merged, &BTreeSet::new(), &own, false).unwrap();
    let path = folder.join(name);
    fs::rename(own, &path).unwrap();
    path
}

fn stage1() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| build("bootstrap/axiomc_self.ax", "selfhost-stage1"))
}

fn five_files() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| build("bootstrap/axiomc.ax", "selfhost-five"))
}

/// A run of a compiler on `t.ax`, which writes `out.ll` whatever the backend is.
struct Compiled {
    code: Option<i32>,
    out: String,
    dir: TempPath,
}

fn compile(compiler: &Path, mode: &str, source: &str) -> Compiled {
    let dir = temp_folder();
    fs::write(dir.join("t.ax"), source).unwrap();
    let mut command = Command::new(compiler);
    match mode {
        "" => command.args(["t.ax", "out.ll"]),
        "--verify-only" => command.args([mode, "t.ax"]),
        _ => command.args([mode, "t.ax", "out.ll"]),
    };
    let (status, out, _) = process::run(command, &dir);
    Compiled {
        code: status.code(),
        out,
        dir,
    }
}

/// `None` if the compiler ended with `code`, printed one line with `reason` and wrote nothing.
fn not_refused(run: &Compiled, prefix: &str, code: i32, reason: &str) -> Option<String> {
    let output = run.dir.join("out.ll").exists();
    let refused = run.code == Some(code)
        && run.out.lines().count() == 1
        && run.out.starts_with(prefix)
        && run.out.contains(reason)
        && !output;
    (!refused).then(|| {
        format!(
            "want {code} `{reason}`, got {:?}, output {output}: {}",
            run.code, run.out
        )
    })
}

/// Runs what a compiler wrote: the exit code and what it printed. `None` if this host cannot.
fn execute(built: &Compiled, mode: &str) -> Option<(Option<i32>, String)> {
    let output = built.dir.join("out.ll");
    let command = match mode {
        "" => {
            let program = built.dir.join("program");
            link_llvm_ir_with_runtime(&output, &program).unwrap();
            Command::new(program)
        }
        "--wasm" => {
            let mut node = Command::new("node");
            node.args([
                "-e",
                "const code = require('node:fs').readFileSync(process.argv[1]);
                 const { exports } = new WebAssembly.Instance(new WebAssembly.Module(code));
                 try { console.log(String(BigInt.asUintN(64, exports.main()))); }
                 catch (e) {
                     if (!(e instanceof WebAssembly.RuntimeError)) throw e;
                     console.log('trap');
                 }",
                "out.ll",
            ]);
            node
        }
        "--arm64" if ARM64 => Command::new(output),
        "--x86_64" if X86_64 => Command::new(output),
        _ => return None,
    };
    let (status, out, err) = process::run(command, &built.dir);
    assert!(mode != "--wasm" || status.success(), "node: {err}");
    Some((status.code(), out))
}

/// What a program printed before its result, and the result: the last word of the last line.
fn result(out: &str) -> (&str, &str) {
    let out = out.trim_end();
    let (console, last) = out.rsplit_once('\n').unwrap_or(("", out));
    (console, last.rsplit(' ').next().unwrap_or_default())
}

/// `axiom run`, the reference interpreter.
fn interpret(source: &str) -> (Option<i32>, String) {
    let dir = temp_folder();
    fs::write(dir.join("t.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["run", "t.ax"]);
    let (status, out, _) = process::run(command, &dir);
    (status.code(), out)
}

/// `top` is on line 2 and `body` on line 4.
fn program(top: &str, body: &str) -> String {
    format!("module t\n{top}\nfn main() -> u64 {{\n  {body}\n}}\n")
}

/// Programs with their results. A shadow in a branch ends with the branch.
const SHADOW: (&str, &str) = (
    "module t
fn f(x: u64) -> u64 {
    let y = x;
    let mut r = y;
    if x > 2 { let y = 100; r += y; } else { let z = 3; r += z; }
    r + y
}
fn main() -> u64 { f(5) * 1000 + f(1) }",
    "110005",
);
const SHORT_CIRCUIT: (&str, &str) = (
    "module t
fn boom(x: u64) -> bool { 100 / x > 3 }
fn main() -> u64 {
    let mut r: u64 = 0;
    if false && boom(0) { r += 1; }
    if true || boom(0) { r += 2; }
    let z = 0 == 1 && boom(0);
    if z { r += 4; }
    r
}",
    "2",
);
const LOOPS: (&str, &str) = (
    "module t
fn collatz(n: u64) -> u64 {
    let mut x = n;
    let mut s: u64 = 0;
    while x != 1 { if x % 2 == 0 { let half = x / 2; x = half; } else { x = 3 * x + 1; } s += 1; }
    s
}
fn main() -> u64 {
    let mut best: u64 = 0;
    let mut i: u64 = 1;
    while i < 200 {
        let mut j: u64 = 0;
        while j < 2 { let c = collatz(i + j); if c > best { best = c; } j += 1; }
        i += 1;
    }
    best
}",
    "124",
);
const RECURSION: (&str, &str) = (
    "module t
fn gcd(a: u64, b: u64) -> u64 { if b == 0 { return a; } gcd(b, a % b) }
fn even(n: u64) -> bool { if n == 0 { return true; } odd(n - 1) }
fn odd(n: u64) -> bool { if n == 0 { return false; } even(n - 1) }
fn main() -> u64 { let mut r = gcd(1071, 462); if even(1000) { r += 500; } r }",
    "521",
);
/// Division, remainder and comparisons above 2^63, where a signed operation differs.
const HIGH_BIT: (&str, &str) = (
    "module t
fn hi(a: u64, b: u64) -> bool { a > b }
fn main() -> u64 {
    let m = 18446744073709551615;
    let h = 9223372036854775808;
    let mut r: u64 = 0;
    if hi(m, h) { r += 1; }
    if hi(h, 1) { r += 2; }
    if m / 10 == 1844674407370955161 { r += 4; }
    if m % 10 == 5 { r += 8; }
    if h >= 9223372036854775807 { r += 16; }
    if 1 <= m { r += 32; }
    m - r
}",
    "18446744073709551552",
);
const EIGHT_PARAMETERS: (&str, &str) = (
    "module t
fn f(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    ((((((a * 10 + b) * 10 + c) * 10 + d) * 10 + e) * 10 + f) * 10 + g) * 10 + h
}
fn main() -> u64 { f(1, 2, 3, 4, 5, 6, 7, 8) }",
    "12345678",
);
const ELSE_IF: (&str, &str) = (
    "module t
fn pick(a: u64, b: u64, f: bool) -> u64 {
    if f && !(a > b) { return 3; } else if b == 2 || a > 100 { return 4; } else { return 5; }
}
fn main() -> u64 {
    pick(1, 2, true) * 100 + pick(9, 2, true) * 10 + pick(9, 1, false)
        + comptime((100 * 6 + 42) / 2 % 100) * 1000
}",
    "21345",
);
const TABLE: (&str, &str) = (
    "module t
table Rows { a: u64, ok: bool, s: str }
fn fill(n: u64) -> u64 uses { Rows } {
    let mut i: u64 = 0;
    while i < n {
        let k = Rows.insert(i * 3, i % 2 == 0, \"ab\\\"c\\n\");
        Rows[k].a += i + 1;
        i += 1;
    }
    Rows.len()
}
fn main() -> u64 uses { Rows } {
    let n = fill(100);
    let mut t: u64 = 0;
    let mut i: u64 = 0;
    while i < Rows.len() {
        if Rows[i].ok && Rows[i].s.len() == 5 { t += Rows[i].a; }
        i += 1;
    }
    Rows.clear();
    t * 1000 + n + Rows.len()
}",
    "9850100",
);
const VEC_AND_MAP: (&str, &str) = (
    "module t
fn main() -> u64 {
    let mut v: Vec<u64> = [];
    v.push(5); v.push(7); v.push(11);
    v[1] = 70;
    let mut m = Map<u64, u64>.new();
    m[9] = 90; m[9] = 91; m[1] = 2;
    m.remove(1);
    let mut r = v.wrapping_sum() + m.get_or(9, 0);
    if m.has(1) { r += 100000; }
    if m.has(9) { r += 1000; }
    let p = v.pop().unwrap_or(0);
    r + p * 10000 + v.len() + m.len()
}",
    "111180",
);
const LITERAL_AND_STRING: (&str, &str) = (
    "module t
fn main() -> u64 {
    let v = [4, 5, 6];
    let mut i: u64 = 0;
    let mut t: u64 = 0;
    while i < 3 { t = t * 10 + v[i]; i += 1; }
    let s = \"ab\\n\";
    t * 10000 + s.len() * 1000 + s.byte_at_or(1, 0)
}",
    "4563098",
);
const PRINT: (&str, &str) = (
    "module t
fn main() -> u64 uses { Console } { Console.print(\"a%d\\n\", 5 > 3, 7); 3 }",
    "3",
);

#[test]
fn every_backend_gives_the_result_of_the_interpreter_or_refuses() {
    #[derive(PartialEq)]
    enum Subset {
        All,
        NotX86_64,
        Llvm,
    }
    use Subset::{All, Llvm, NotX86_64};
    #[rustfmt::skip]
    let rows = [
        (SHADOW, All), (SHORT_CIRCUIT, All), (LOOPS, All), (RECURSION, All), (HIGH_BIT, All),
        (ELSE_IF, All), (EIGHT_PARAMETERS, NotX86_64), (TABLE, Llvm), (VEC_AND_MAP, Llvm),
        (LITERAL_AND_STRING, Llvm), (PRINT, Llvm),
    ];
    let mut wrong = Vec::new();
    for ((source, value), subset) in &rows {
        let (code, reference) = interpret(source);
        assert_eq!(code, Some(0), "{source}\n{reference}");
        assert_eq!(result(&reference).1, *value, "{source}\n{reference}");
        for mode in BACKENDS {
            let built = compile(stage1(), mode, source);
            let refused = match mode {
                "" => false,
                "--x86_64" => *subset != All,
                _ => *subset == Llvm,
            };
            if refused {
                if let Some(error) = not_refused(&built, SELF, 6, "this backend") {
                    wrong.push(format!("{mode}: {error}\n{source}"));
                }
            } else if built.code != Some(0) {
                wrong.push(format!("{mode}: {:?} {}\n{source}", built.code, built.out));
            } else if let Some((code, out)) = execute(&built, mode) {
                let (console, got) = result(&out);
                let same_console = !mode.is_empty() || console == result(&reference).0;
                if code != Some(0) || got != *value || !same_console {
                    wrong.push(format!(
                        "{mode}: want {value}, got {code:?} {out}\n{source}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Stage-0 has no `impl` for `u64`, so there is no reference for this one.
#[test]
fn a_trait_method_and_comptime_have_their_values_on_llvm_only() {
    let source = "module t
trait Scorer { fn boost(self, n: u64) -> u64; }
impl Scorer for u64 { fn boost(self, n: u64) -> u64 { self * n + 1 } }
fn main() -> u64 { let x: u64 = 6; let c = comptime(100 * 6 + 42); x.boost(7) + c }";
    let built = compile(stage1(), "--llvm", source);
    assert_eq!(built.code, Some(0), "{}", built.out);
    let (code, out) = execute(&built, "").unwrap();
    assert_eq!((code, result(&out).1), (Some(0), "685"), "{out}");
    for mode in &BACKENDS[1..] {
        let built = compile(stage1(), mode, source);
        assert_eq!(not_refused(&built, SELF, 6, "this backend"), None);
    }
}

/// A native binary ends with the exit code of the row. A Wasm module traps.
#[test]
fn every_backend_faults_where_the_interpreter_does() {
    const MAX: &str = "18446744073709551615";
    let binary = |op: &str, x: &str, y: &str| {
        let top = format!("fn f(x: u64, y: u64) -> u64 {{ x {op} y }}");
        program(&top, &format!("f({x}, {y})"))
    };
    let p = program;
    let table = "module t\ntable R { a: u64 }\nfn main() -> u64 uses { R } { let _k = R.insert(5); R[1].a }";
    // The last column: only the LLVM backend has the construct. The native runtime ends with 102 at
    // a Vec bound, also in a Stage-0 build.
    #[rustfmt::skip]
    let rows = [
        (binary("+", MAX, "1"), 101, false),
        (binary("*", "4294967296", "4294967296"), 101, false),
        (binary("-", "0", "1"), 101, false),
        (binary("/", "1", "0"), 101, false),
        (binary("%", "1", "0"), 101, false),
        (p("", &format!("let mut x = {MAX}; x += 1; x")), 101, false),
        (p("", "let mut x = 0; x -= 1; x"), 101, false),
        (p("fn h(x: u64) -> u64 requires { x > 4 } { x }", "h(3)"), 102, false),
        (table.to_owned(), 101, true),
        (p("", "let mut v: Vec<u64> = []; v.push(5); v[1]"), 102, true),
        (p("fn at(i: u64) -> u64 { let v = [4, 5, 6]; v[i] }", "at(3)"), 102, true),
    ];
    let mut wrong = Vec::new();
    for (source, fault, llvm_only) in &rows {
        let (code, reference) = interpret(source);
        assert_ne!(code, Some(0), "{source}\n{reference}");
        for mode in BACKENDS {
            if *llvm_only && !mode.is_empty() {
                continue;
            }
            let built = compile(stage1(), mode, source);
            if built.code != Some(0) {
                wrong.push(format!("{mode}: {:?} {}\n{source}", built.code, built.out));
            } else if let Some((code, out)) = execute(&built, mode) {
                let faulted = match mode {
                    "--wasm" => out.trim_end() == "trap",
                    _ => code == Some(*fault),
                };
                if !faulted {
                    wrong.push(format!(
                        "{mode}: want {fault}, got {code:?} {out}\n{source}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Each row: the exit code, the program, and the place and reason in the one line of output.
#[test]
fn a_program_outside_the_subset_is_refused_with_its_place() {
    let p = program;
    let table = |columns: &str, body: &str| {
        format!(
            "module t\ntable T {{ {columns} }}\nfn main() -> u64 uses {{ T }} {{\n  {body}\n}}\n"
        )
    };
    let text = str::to_owned;
    let wrong_signature =
        "trait S { fn b(self) -> u64; }\nimpl S for u64 { fn b(self, x: u64) -> u64 { x } }";
    #[rustfmt::skip]
    let rows = [
        // Tokens.
        (2, p("", "/* x */ 1"), "t:4:3: `/*` is not in"),
        (2, p("", "0x"), "t:4:3: expected a digit after the integer prefix"),
        (2, p("", "let x = 1.5.2; 1"), "t:4:11: invalid float literal"),
        (2, p("", "18446744073709551616"), "t:4:3: the integer does not fit in u64"),
        (2, p("", "let x = 'a'; 1"), "t:4:11: unknown character"),
        (2, p("", "let é = 1; 1"), "t:4:7: unknown character"),
        (2, p("", "let s = \"a\\q\"; 1"), "t:4:14: unknown escape"),
        (2, text("module t\nfn main() -> u64 { let s = \"abc; 1 }\n"), "t:2:28: a string must end"),
        // Types.
        (3, p("", "let x: i64 = 9223372036854775808; 1"), "t:4:16: integer literal is out of range for i64"),
        (3, p("fn f(x: i64, n: u64) -> i64 { x / n }", "1"), "t:2:35: [SIGN_MISMATCH]"),
        (2, p("fn f(x: u8) -> u64 { 1 }", "1"), "t:2:9: type `u8` is not in"),
        (2, p("table T { a: f32 }", "1"), "t:2:14: type `f32` is not in"),
        // Expressions and statements.
        (2, p("", "12 10"), "t:4:6: expected `;` or `}`, found `10`"),
        (3, p("", "-1"), "t:4:3: expected u64, found i64"),
        (3, p("", "1?"), "t:4:4: `?` requires a Result operand"),
        (2, p("", "match 1 { 1 if true => 2, _ => 3 }"), "t:4:15: expected"),
        (3, p("", "break; 1"), "t:4:3: `break` outside of a loop"),
        (3, p("", "let x = if true { 1 } else { false }; x"), "t:4:32: expected u64, found bool"),
        (2, p("", "let t = (1, 2, 3, 4, 5); 1"), "t:4:11: tuples support up to 4 elements"),
        (2, p("", "let f = |a, b, c, d, e| a; 1"), "t:4:24: closures support up to 4 parameters"),
        (2, p("", "1 = 2; 1"), "t:4:5: only a variable, struct field, table column or element"),
        (3, p("", "if true { 1 } else { false }"), "t:4:24: expected u64, found bool"),
        // Items.
        (2, p("struct P { x: HttpHandler }", "1"), "t:2:15: only scalars, Tensor, Ptr, enums, named structs and Option are supported as struct fields"),
        (2, p("enum E {}", "1"), "t:2:6: an enum without variants"),
        (3, p("test \"a\" { while false decreases { 1 } { } }", "1"), "t:2:12: an `invariant` or `decreases` in a test"),
        (3, p("test \"a\" { assert(1); }", "1"), "t:2:19: expected bool, found u64"),
        (2, p("const X: u64 = 3;", "1"), "t:2:1: expected `fn`, `table`, `struct`, `enum`, `typestate`, `trait`, `impl` or `test`"),
        (2, p("@memo", "1"), "t:2:1: only `@gpu`, `@server` and `@client` annotations are in the self-hosted subset"),
        (2, p("fn f<A,B,C,D,E>(a:A,b:B,c:C,d:D,e:E)->A {a}", "1"), "t:2:14: generic functions support up to 4 type parameters"),
        (2, p("fn f(x: u64) -> u64 decreases { x } { x }", "1"), "t:2:21: expected `{`, found `decreases`"),
        (2, p("fn f(x: u64) -> u64 { old(x) }", "1"), "`old`"),
        (2, p("fn f(x: u64, x: u64) -> u64 { x }", "1"), "t:2:14: `x` is defined twice"),
        // Names, types, effects and mutability.
        (3, p("", "12 & true"), "t:4:8: expected u64, found bool"),
        (3, p("", "12 ^ true"), "t:4:8: expected u64, found bool"),
        (3, p("", "1 << true"), "t:4:8: expected u64, found bool"),
        (3, p("", "1 +% true"), "t:4:8: expected u64, found bool"),
        (3, p("", "let mut x = 1; x *= true; x"), "t:4:23: expected u64, found bool"),
        (3, p("", "x"), "t:4:3: undefined variable `x`"),
        (3, p("", "f(1)"), "t:4:3: undefined function `f`"),
        (3, p("fn f() -> u64 { 1 }", "f(1)"), "t:4:3: `f` is called with another number"),
        (3, p("fn f(x: u64) -> u64 { x }", "f(true)"), "t:4:5: expected u64, found bool"),
        (3, p("", "1 + true"), "t:4:7: expected u64, found bool"),
        (3, p("", "if 1 { return 1; } 2"), "t:4:6: expected bool, found u64"),
        (3, p("", "true"), "t:4:3: expected u64, found bool"),
        (3, p("", "if true { return 1; }"), "t:3:4: `main` can end without a result"),
        (3, p("", "if \"a\" < \"a\" { return 1; } 2"), "t:4:7: expected u64, i64 or f64"),
        (3, p("fn f() -> u64 { 1 }\nfn f() -> u64 { 2 }", "1"), "t:3:4: `f` is defined twice"),
        (3, p("", "let x = 1; x = 2; x"), "cannot mutate immutable binding `x`"),
        (3, p("fn f(x: u64) -> u64 { x = 2; x }", "1"), "cannot mutate immutable binding `x`"),
        (3, p("", "let v = [5]; v.push(1); 1"), "cannot mutate immutable binding `v`"),
        (3, p("", "let mut v = [5]; let w = v; 1"), "`v` copies or moves a value with one owner"),
        (3, p("", "let v = [5]; v.zork(); 1"), "t:4:18: method `zork` is not in"),
        (3, p("", "Zork.zork(1)"), "t:4:3: undefined name `Zork`"),
        (3, p("", "Console.print(\"x\"); 1"), "t:4:3: `Console` needs an effect"),
        (3, p("fn f() -> u64 uses { Zork } { 1 }", "1"), "t:2:22: effect `Zork` is not in"),
        (3, table("a: u64", "T[0].z"), "t:4:8: the table has no column `z`"),
        (3, table("a: u64", "let _k = T.insert(1, 2); 1"), "another number"),
        (3, table("a: u64", "let _k = T.insert(true); 1"), "expected u64, found bool"),
        (3, p("fn g() -> u64 { 9 }", "comptime(g())"), "in `comptime`"),
        (3, text("module t\nfn main() -> u64 { let x = 1; comptime(x + 1) }\n"), "t:2:40: a variable in `comptime`"),
        (3, p("", "comptime(1 - 2)"), "arithmetic overflow in `comptime`"),
        (3, p("", "comptime(1 / 0)"), "division by zero in `comptime`"),
        (3, p("fn g(x: u64) -> u64 { let y = x; y }\nfn f(x: u64) -> u64 ensures |r| { r == g(x) } { x }", "1"), "t:3:40: a call in a contract"),
        (3, p(wrong_signature, "1"), "another signature than in the trait"),
        (3, p("impl Z for u64 { fn b(self) -> u64 { 1 } }", "1"), "t:2:6: undefined trait `Z`"),
        // Input. Without a header there is no module name for the place.
        (1, p("import nosuch;", "1"), "t:2:8: cannot find this module"),
        (1, text("fn main() -> u64 { 1 }\n"), "expected `module <name>`"),
        (1, text("module t\nfn main() -> u64 { 1 }\0\n"), "zero byte"),
        // Not a program that a backend can start.
        (6, text("module t\nfn f() -> u64 { 1 }\n"), "the program has no `fn main() -> u64`"),
        (6, String::new(), "the program has no `fn main() -> u64`"),
        (6, text("module t\nfn main() -> bool { true }\n"), "only `fn main() -> u64`"),
    ];
    let wrong: Vec<String> = rows
        .iter()
        .filter_map(|(code, source, reason)| {
            let built = compile(stage1(), "", source);
            let error = not_refused(&built, SELF, *code, reason)?;
            Some(format!("{error}\n{source}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_exit_code_tells_bad_usage_and_a_failed_write_apart() {
    for compiler in [stage1(), five_files()] {
        let dir = temp_folder();
        fs::write(dir.join("t.ax"), program("", "1")).unwrap();
        for (args, code) in [
            (&[][..], 1),
            (&["missing.ax", "out.ll"], 1),
            (&["t.ax", "no/such/folder/out.ll"], 4),
        ] {
            let mut command = Command::new(compiler);
            command.args(args);
            let (status, out, _) = process::run(command, &dir);
            assert_eq!(status.code(), Some(code), "{args:?}: {out}");
        }
    }
}

#[test]
fn deep_nesting_ends_with_a_reason_and_no_signal() {
    let depth = 200_000;
    let rows = [
        program("", &vec!["1"; depth].join(" + ")),
        program("", &format!("{}1{}", "(".repeat(depth), ")".repeat(depth))),
    ];
    for (compiler, prefix) in [(stage1(), SELF), (five_files(), FIVE)] {
        for (row, source) in rows.iter().enumerate() {
            let built = compile(compiler, "", source);
            assert!(
                matches!(built.code, Some(2 | 3)) && built.out.starts_with(prefix),
                "{prefix}row {row}: {:?} {}",
                built.code,
                built.out
            );
        }
    }
}

#[test]
fn the_five_file_compiler_agrees_faults_or_refuses() {
    let mut wrong = Vec::new();
    #[rustfmt::skip]
    let values = [SHADOW, SHORT_CIRCUIT, LOOPS, RECURSION, HIGH_BIT, EIGHT_PARAMETERS];
    for (source, value) in values {
        let built = compile(five_files(), "", source);
        if built.code != Some(0) {
            wrong.push(format!("{:?} {}\n{source}", built.code, built.out));
            continue;
        }
        let (code, out) = execute(&built, "").unwrap();
        if code != Some(0) || result(&out).1 != value {
            wrong.push(format!("want {value}, got {code:?} {out}\n{source}"));
        }
    }
    for body in [
        "let x = 18446744073709551615; x + 1",
        "let x = 0; x - 1",
        "let x = 0; 1 / x",
        "let x = 4294967296; x * x",
    ] {
        let source = program("", body);
        let built = compile(five_files(), "", &source);
        let fault = (built.code == Some(0)).then(|| execute(&built, "").unwrap());
        if !matches!(fault, Some((Some(101), _))) {
            wrong.push(format!(
                "want a fault, got {fault:?} {}\n{source}",
                built.out
            ));
        }
    }
    let p = program;
    #[rustfmt::skip]
    let refusals = [
        (2, p("", "12 & 10"), "4:6: `&` is not in"),
        (2, p("", "12 10"), "4:6: expected `;` or `}`"),
        (2, p("", "0x10"), "4:3: only decimal integers"),
        (2, p("", "!true; 1"), "4:3: `!` is not in"),
        (2, p("", "let s = \"a\"; 1"), "4:11: `\"` is not in"),
        (2, p("", "let x: i64 = 1; 1"), "4:10: type `i64` is not in"),
        (2, p("", "let x = 1; x.b()"), "4:15: `.` is not in"),
        (2, p("", "let x = if true { 1 } else { 2 }; x"), "4:11: expected an expression"),
        (2, p("fn f(x: u64) -> u64 requires { x > 0 } { x }", "1"), "2:21: `requires` is not in"),
        (2, p("table T { a: u64 }", "1"), "2:1: `table` is not in"),
        (2, p("import nosuch;", "1"), "2:1: `import` is not in"),
        (3, p("", "x"), "4:3: undefined variable `x`"),
        (3, p("", "f(1)"), "4:3: undefined function `f`"),
        (3, p("", "comptime(1)"), "4:3: undefined function `comptime`"),
        (3, p("", "1 + true"), "4:7: expected u64, found bool"),
        (3, p("", "true"), "4:3: expected u64, found bool"),
        (3, p("", "if true { 1 } else { 2 }"), "4:13: only the block of a function has a value"),
        (3, p("", "let x = 1; x = 2; x"), "cannot mutate immutable binding `x`"),
        (3, p("fn f() -> u64 { 1 }\nfn f() -> u64 { 2 }", "1"), "3:4: `f` is defined twice"),
        (2, String::new(), "expected `module`, found the end of the file"),
    ];
    for (code, source, reason) in &refusals {
        let built = compile(five_files(), "", source);
        if let Some(error) = not_refused(&built, FIVE, *code, reason) {
            wrong.push(format!("{error}\n{source}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The number of functions that the run reports as proven.
fn proven(run: &Compiled) -> usize {
    const LINE: &str = "[axiomc-self] Z3 Formal Verification: PROVEN functions: ";
    let count = run.out.lines().find_map(|l| l.strip_prefix(LINE));
    count.map_or(0, |n| n.parse().unwrap())
}

/// Stage 1 counts functions with `ensures`. Stage-0 can also prove other functions.
fn stage0_disagrees(source: &str, expected: &[&str]) -> Option<String> {
    let dir = temp_folder();
    fs::write(dir.join("t.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["check", "t.ax", "--json"]);
    let (status, out, err) = process::run(command, &dir);
    let report: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    let verdicts = report["tier1_verifications"].as_array().unwrap();
    let module = report["module"].as_str().unwrap();
    let proves = |name: &str| {
        let prefix = format!("{module}.{name}#");
        verdicts.iter().any(|v| {
            v["status"] == "PROVEN" && v["symbol"].as_str().is_some_and(|s| s.starts_with(&prefix))
        })
    };
    let agrees = status.success()
        && report["status"] == "OK"
        && expected.iter().all(|name| proves(name))
        && verdicts
            .iter()
            .all(|v| v["status"] == "PROVEN" || v["status"] == "UNCHECKED");
    (!agrees)
        .then(|| format!("Stage-0 disagrees, expected proofs for {expected:?}:\n{source}\n{out}"))
}

#[test]
fn a_contract_is_proven_only_if_it_holds() {
    let f = |contract: &str, body: &str| {
        format!("module t\nfn f(x: u64) -> u64 {contract} {{ {body} }}\nfn main() -> u64 {{ 0 }}\n")
    };
    let calls = |g: &str, f: &str| {
        format!(
            "module t\nfn g(x: u64) -> u64 {g}\nfn f(x: u64) -> u64 {f}\nfn main() -> u64 {{ 0 }}\n"
        )
    };
    let failed = "Proof FAILED (counterexample found) for `f`";
    let weak = "UNPROVEN `f`: the contracts";
    let one = "ensures |r| { r >= 1 }";
    let positive = "requires { x > 0 } ensures |r| { r >= 1 }";
    let zero = |call: &str| format!("ensures |r| {{ r == 0 }} {{ let _x = {call}; 0 }}");
    #[rustfmt::skip]
    let refused = [
        // A branch with an `else` dropped the rest of the function.
        (f("requires { x < 1000 } ensures |r| { r == 0 }", "if x > 5 { let y = 1; } else { let z = 2; } x + 100"), failed),
        (f("ensures |r| { r <= 1 }", "if x > 5 { let y = 1; } x"), failed),
        // Wraparound and undefined operations, also in the contract.
        (f("ensures |r| { r > x }", "x + 1"), failed),
        (f("ensures |r| { r <= x }", "x - 1"), failed),
        (f("ensures |r| { r <= 100 }", "100 / x"), failed),
        (f("ensures |r| { r >= 0 }", "let y = x + x; y"), failed),
        (f("ensures |r| { r >= 1 - 2 }", "x"), failed),
        // Assignments, shadows and returns.
        (f("requires { x < 1000 } ensures |r| { r == 0 }", "let mut y = x; y += 1; y"), failed),
        (f("ensures |r| { r == 1 }", "let y = x; if x > 3 { let y = 1; } y"), failed),
        (f("ensures |r| { r == 1 }", "if x == 1 { return x; } if x == 2 { return 2; } 1"), failed),
        (f("ensures |r| { x == 1 }", "1"), failed),
        (f("requires { x > 5 && x < 3 } ensures |r| { r == 99 }", "x"), "no input satisfies `requires`"),
        (f("requires { x > 5, x < 3 }", "x"), "no input satisfies `requires`"),
        ("module t\nfn main() -> u64 requires { false } { 0 }\n".to_owned(), "no input satisfies `requires`"),
        (f("ensures |r| { r == 0 }", "let mut i = x; while i > 1 { i -= 1; } i"), "UNPROVEN `f`: the inferred loop invariants"),
        (f("ensures |r| { r == 0 }", "while x > 0 { } x"), "UNPROVEN `f`: the inferred loop invariants"),
        // Only the contract of a callee counts.
        (calls(&format!("{positive} {{ x }}"), &format!("{one} {{ g(x) }}")), weak),
        (calls("{ if x > 0 { return x; } 1 }", &format!("{one} {{ g(x) }}")), weak),
        // A callee without `ensures` has to end with a result too, however far away it is.
        (calls("requires { x < 10 } { 1 / 0 }", &zero("g(0)")), "Proof FAILED (counterexample found) for `g`"),
        (calls("{ 18446744073709551615 + 1 }", &zero("g(0)")), "Proof FAILED (counterexample found) for `g`"),
        (calls("{ let mut i = x; while i < 1 { i = 1 / 0; } i }", &zero("g(0)")), "UNPROVEN `g`: the inferred loop invariants"),
        (calls("{ h(x) }\nfn h(x: u64) -> u64 { 1 / x }", &zero("g(0)")), "Proof FAILED (counterexample found) for `h`"),
        // Nothing runs here that could check a `requires` which has no proof.
        (calls(&format!("{positive} {{ x }}"), "{ g(0) }"), "t:3:23: UNPROVEN `requires` of `g`"),
    ];
    #[rustfmt::skip]
    let kept: &[(String, &[&str])] = &[
        (f("ensures |r| { r <= 10 }", "let mut y = x; if x > 10 { y = 10; } y"), &["f"]),
        (f("ensures |r| { r == 0 }", "let mut i = x; while i > 0 { i -= 1; } i"), &["f"]),
        (f("requires { x < 10 } ensures |r| { r <= 10 }", "let mut y = x; y += 1; y"), &["f"]),
        (f("requires { x < 100 } ensures |r| { r > x }", "x + 1"), &["f"]),
        (f("ensures |r| { r == x }", "let y = x; if x > 3 { let y = 1; } y"), &["f"]),
        (f("ensures |r| { r <= 2 }", "let mut y = 0; if x > 5 { y = 1; } y + 1"), &["f"]),
        ("module t\nfn f(x: u64) -> bool ensures |r| { r == (x > 3) } { if x > 3 { return true; } false }\nfn main() -> u64 { 0 }\n".to_owned(), &["f"]),
        (calls("ensures |r| { r <= 1 } { if x > 3 { return 1; } 0 }", "{ x }"), &["g"]),
        (calls(&format!("{one} {{ if x > 0 {{ return x; }} 1 }}"), &format!("{one} {{ g(x) }}")), &["g", "f"]),
        (calls(&format!("{positive} {{ x }}"), &format!("{positive} {{ g(x) }}")), &["g", "f"]),
        (calls("requires { x < 10 } { 1 / (x + 1) }", &zero("g(9)")), &["f"]),
        (f("requires { x < 10 }", "x"), &[]),
    ];
    let mut wrong = Vec::new();
    for (source, reason) in &refused {
        let run = compile(stage1(), "--verify-only", source);
        if let Some(error) = not_refused(&run, SELF, 5, reason) {
            wrong.push(format!("{error}\n{source}"));
        }
    }
    for (source, expected) in kept {
        let run = compile(stage1(), "--verify-only", source);
        if run.code != Some(0) || proven(&run) != expected.len() {
            wrong.push(format!(
                "want proofs for {expected:?}, got {:?} {}\n{source}",
                run.code, run.out
            ));
        } else {
            wrong.extend(stage0_disagrees(source, expected));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Small random functions. Arithmetic stays linear, so that Z3 answers fast.
struct Generator(u64);

impl Generator {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len() as u64) as usize]
    }

    fn term(&mut self, names: &[&str], depth: u64) -> String {
        if depth == 0 || self.below(2) == 0 {
            return match self.below(3) {
                0 => self.below(7).to_string(),
                _ => self.pick(names).to_owned(),
            };
        }
        let left = self.term(names, depth - 1);
        match self.below(4) {
            0 => format!("({left} / {})", self.below(3) + 1),
            1 => format!("({left} % {})", self.below(3) + 1),
            2 => format!("({left} - {})", self.term(names, depth - 1)),
            _ => format!("({left} + {})", self.term(names, depth - 1)),
        }
    }

    fn condition(&mut self, names: &[&str]) -> String {
        let op = self.pick(&["<", "<=", ">", ">=", "==", "!="]);
        format!("{} {op} {}", self.term(names, 1), self.term(names, 1))
    }

    /// Up to two statements. A name that they declare ends with their block.
    fn statements<'a>(
        &mut self,
        names: &mut Vec<&'a str>,
        mutable: &mut Vec<&'a str>,
        depth: u64,
    ) -> String {
        let mut text = String::new();
        for _ in 0..self.below(3) {
            match self.below(3) {
                0 => {
                    let name = self.pick(&["a", "b", "x"]);
                    let is_mut = self.below(2) == 0;
                    let value = self.term(names, 2);
                    let keyword = if is_mut { "let mut" } else { "let" };
                    text += &format!("{keyword} {name} = {value}; ");
                    names.push(name);
                    mutable.retain(|m| *m != name);
                    if is_mut {
                        mutable.push(name);
                    }
                }
                1 if !mutable.is_empty() => {
                    let name = self.pick(mutable);
                    let op = self.pick(&["=", "+=", "-="]);
                    text += &format!("{name} {op} {}; ", self.term(names, 1));
                }
                _ if depth > 0 => {
                    let condition = self.condition(names);
                    let block = |g: &mut Self| {
                        g.statements(&mut names.clone(), &mut mutable.clone(), depth - 1)
                    };
                    let mut then = block(self);
                    let other = (self.below(2) == 0).then(|| block(self));
                    if self.below(3) == 0 {
                        then += &format!("return {}; ", self.term(names, 1));
                    }
                    text += &format!("if {condition} {{ {then}}} ");
                    if let Some(other) = other {
                        text += &format!("else {{ {other}}} ");
                    }
                }
                _ => {}
            }
        }
        text
    }

    fn program(&mut self) -> String {
        let requires = match self.below(5) {
            0 => String::new(),
            _ => {
                let (x, y) = (self.below(20) + 3, self.below(20) + 3);
                format!("requires {{ x <= {x}, y <= {y} }}")
            }
        };
        let mut names = vec!["x", "y"];
        let ensures = match self.below(4) {
            0 => format!("r <= {}", self.below(90) + 5),
            1 => format!("r >= {}", self.term(&names, 1)),
            2 => format!("r <= {}", self.term(&names, 1)),
            _ => self.condition(&["x", "y", "r", "r"]),
        };
        let body = self.statements(&mut names, &mut Vec::new(), 2);
        let tail = self.term(&names, 2);
        format!(
            "module p\nfn f(x: u64, y: u64) -> u64 {requires} ensures |r| {{ {ensures} }} {{ {body}{tail} }}\nfn main() -> u64 {{ 0 }}\n"
        )
    }
}

#[test]
fn what_stage1_proves_in_random_functions_stage0_proves_too() {
    let compiler = stage1();
    let seeds: Vec<u64> = (1..=160).collect();
    let results: Vec<(usize, Vec<String>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = seeds
            .chunks(40)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut accepted = 0;
                    let mut wrong = Vec::new();
                    for seed in chunk {
                        // Spreads the small seeds over the state.
                        let mut generator = Generator(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                        let source = generator.program();
                        let run = compile(compiler, "--verify-only", &source);
                        match run.code {
                            Some(0) if proven(&run) == 1 => {
                                accepted += 1;
                                wrong.extend(stage0_disagrees(&source, &["f"]));
                            }
                            // Unreachable code, or a contract without a proof.
                            Some(3 | 5) => {}
                            code => wrong.push(format!("{code:?} {}\n{source}", run.out)),
                        }
                    }
                    (accepted, wrong)
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let accepted: usize = results.iter().map(|r| r.0).sum();
    let wrong: Vec<String> = results.into_iter().flat_map(|r| r.1).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Without accepted programs the comparison would say nothing.
    assert!(accepted >= 20, "only {accepted} accepted");
}
