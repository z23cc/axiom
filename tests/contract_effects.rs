#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::check::{check_module, CheckResult};
use axiom::parser::parse_module;
use std::{fs, process::Command};

const PRELUDE: &str = r#"module demo
table T { v: u64 }
struct S { n: u64 }
impl S {
    fn bump(mut self) -> bool { self.n = self.n + 1; true }
    fn save(self) -> bool uses { Fs } { Fs.write_text("p", "s") }
    fn get(self) -> u64 { self.n }
}
struct Guard { n: u64 }
impl Drop for Guard {
    fn drop(self) -> unit uses { Fs } { let ok = Fs.write_text("p", "d"); }
}
extern fn ext(x: u64) -> u64;
effect E { fn op(x: u64) -> bool; }
fn save(x: u64) -> u64 uses { Fs } { let ok = Fs.write_text("p", "f"); x }
fn identity(x: u64) -> u64 { x }
fn apply(x: u64, g: fn(u64) -> u64) -> u64 { g(x) }
fn append(mut v: Vec<u64>) -> bool { v.push(1); true }
fn consume(take v: Vec<u64>) -> u64 { v.len() }
fn put(k: Key<T>) -> bool uses { T } { T[k].v = 1; true }
fn write(k: Key<T>) -> bool uses { T } { put(k) }
fn get(k: Key<T>) -> u64 uses { T } { T[k].v }
fn read(k: Key<T>) -> u64 uses { T } { get(k) }
"#;

const SIGNATURE: &str = "fn t(x: u64, k: Key<T>, mut v: Vec<u64>, mut vs: Vec<Vec<u64>>,
    mut s: S, c: Channel<u64>, a: str, b: str) -> u64 uses { Fs, Ffi, Clock, Rand, Gpu, E, T }";

fn check(function: &str) -> CheckResult {
    let source = format!("{PRELUDE}{function}");
    check_module(&parse_module(&source).unwrap_or_else(|e| panic!("{function}\n{e:?}")))
}

// Mark the start of the offending expression or argument with '#'.
fn reject(function: &str) {
    let (before, after) = function.split_once('#').unwrap();
    let line = PRELUDE.lines().count() + before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap().len() + 1;
    let result = check(&format!("{before}{after}"));
    assert!(
        result.diagnostics.iter().any(|d| {
            d.code == "CONTRACT_EFFECT"
                && d.severity == "ERROR"
                && d.symbol == "t"
                && (d.line, d.col) == (line, col)
                && d.auto_patches.is_empty()
        }),
        "{function}\nexpected CONTRACT_EFFECT at {line}:{col}, got {result:?}"
    );
}

fn reject_predicates(cases: &[&str]) {
    for expr in cases {
        reject(&format!("{SIGNATURE}\nrequires {{ {expr} }} {{ x }}"));
        reject(&format!("{SIGNATURE}\nensures |r| {{ {expr} }} {{ x }}"));
        reject(&format!(
            "{SIGNATURE} {{
            let mut i: u64 = 0;
            while i < 3 invariant {{ {expr} }} {{ i = i + 1; }}
            i
        }}"
        ));
    }
}

#[test]
fn contracts_reject_external_operations_even_with_declared_capabilities() {
    reject_predicates(&[
        r#"#Fs.write_text("p", "x")"#,
        r#"Str.len(sanitize(#Fs.read_text("p"))) >= 0"#,
        "#Clock.now() >= 0",
        "#Rand.range(0, 5) >= 0",
        "#Time.now_ns() >= 0",
        "#Gpu.available() >= 0",
        "#Mem.live_bytes() >= 0",
        "#c.send(1) == ()",
        "#c.recv() >= 0",
        "sanitize(#ext(x)) >= 0",
        "#E.op(x)",
        "#@server { true }",
        "if x > 0 { #spawn { let z = 1; } true } else { true }",
        "if x > 0 { #par_for i in 0..3 { let z = i; } true } else { true }",
    ]);
}

#[test]
fn contracts_check_calls_callbacks_nested_expressions_and_implicit_drop() {
    reject_predicates(&[
        "#save(x) == x",
        "#s.save()",
        "apply(x, #save) == x",
        "apply(x, |y| #save(y)) == x",
        "if x > 0 { #save(x) == x } else { true }",
        "match x { 0 => #save(x) == 0, _ => true }",
        "if x > 0 { let y = #save(x); y == x } else { true }",
        "if x > 0 { let mut j: u64 = 0; while j < 2 invariant { j <= 2 } { j = j + 1; }
            #save(x) == x } else { true }",
        "if x > 0 { #let g = Guard { n: x }; true } else { true }",
    ]);
}

#[test]
fn formatting_an_effectful_expression_is_rejected() {
    // Interpolation currently uses spans relative to the embedded expression.
    let result = check(
        r#"fn t() -> u64 uses { Clock }
        requires { Str.len(f"{Clock.now()}") > 0 } { 0 }"#,
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| { d.code == "CONTRACT_EFFECT" && d.severity == "ERROR" && d.symbol == "t" }),
        "{result:?}"
    );
}

#[test]
fn contracts_cannot_mutate_or_consume_program_state() {
    reject_predicates(&[
        "if x > 0 { #v.push(1); true } else { true }",
        "append(#mut v)",
        "if x > 0 { s.#n = 1; true } else { true }",
        "#s.bump()",
        "if x > 0 { #vs[0].push(1); true } else { true }",
        "if x > 0 { let mut w = #v; w.push(1); true } else { true }",
        "if x > 0 { T[k].#v = 1; true } else { true }",
        "if x > 0 { let key = #T.insert(1); true } else { true }",
        // A table has no such method.
        "#T.exists(k)",
        "#put(k)",
        "#write(k)",
    ]);
    reject("fn t(take v: Vec<u64>) -> u64 requires { consume(take #v) >= 0 } { 0 }");
}

#[test]
fn loop_contracts_isolate_handlers_and_check_decreases() {
    reject(
        "fn t() -> u64 uses { Fs } {
        let mut i: u64 = 0;
        while i < 3 decreases #save(3 - i) { i = i + 1; }
        i
    }",
    );
    reject(
        "fn t(x: u64) -> u64 {
        handle if x > 0 {
            let mut i: u64 = 0;
            while i < 3 invariant { #E.op(i) } { i = i + 1; }
            i
        } else { 0 } with E { op(y) => true, }
    }",
    );
}

#[test]
fn contracts_allow_reads_pure_calls_local_mutation_and_local_handlers() {
    for expr in [
        "v.len() == 0 || v[0] == x",
        "T[k].v == x",
        "T.len() >= 0",
        "T.sum(v) >= 0",
        "get(k) == x",
        "read(k) == x",
        "identity(x) == x",
        "s.get() == x",
        "apply(x, identity) == x",
        "apply(x, |y| y) == x",
        "if x > 0 { let mut w: Vec<u64> = Vec.new(); w.push(1); w.len() == 1 } else { true }",
        "a == b && a.len() == b.len()",
    ] {
        let result = check(&format!("{SIGNATURE} requires {{ {expr} }} {{ x }}"));
        assert!(!result.has_errors(), "{expr}: {result:?}");
    }
    let result = check(
        "fn t(x: u64) -> u64
        requires { handle E.op(x) with E { op(y) => true, } }
        ensures |r| { r == old(x) } { x }",
    );
    assert!(!result.has_errors(), "{result:?}");
}

#[test]
fn the_predicate_of_a_type_is_checked_like_a_contract() {
    for predicate in [
        r#"Str.len(#Fs.read_text("/etc/hosts")) < self"#,
        "#Clock.now() < self",
        "#save(self) == self",
        "apply(self, #save) == self",
        "#E.op(self)",
        "handle E.op(self) with E { op(y) => #save(y) == y, }",
    ] {
        // Also a type that nothing uses.
        reject(&format!("type t = u64 where {predicate};"));
        reject(&format!(
            "type t = u64 where {predicate};\nfn f(x: t) -> u64 {{ x }}"
        ));
    }
    for (predicate, code) in [
        ("self + 1", "CONTRACT_NOT_BOOL"),
        (r#"self == "a""#, "TYPE_MISMATCH"),
        ("append(self)", "TYPE_MISMATCH"),
        ("nothing(self)", "UNKNOWN_FUNCTION"),
    ] {
        let result = check(&format!("type t = u64 where {predicate};"));
        let mut errors = result.diagnostics.iter().filter(|d| d.severity == "ERROR");
        assert!(
            errors.any(|d| (d.code.as_str(), d.symbol.as_str()) == (code, "t")),
            "{predicate}: {result:?}"
        );
    }
}

#[test]
fn an_effect_cannot_have_the_name_of_a_built_in_one() {
    let hidden = r#"effect Fs { }
        fn main() -> u64 { handle Str.len(Fs.read_text("/etc/hosts")) with Fs { } }"#;
    let mut cases = vec![("Fs", hidden.to_owned())];
    for name in [
        "AuditLog", "Clock", "Console", "Ffi", "Fs", "Gpu", "Io", "Mem", "Net", "Out", "Rand",
        "Task", "Time",
    ] {
        for operations in ["", "fn op(x: u64) -> u64;"] {
            cases.push((name, format!("effect {name} {{ {operations} }}")));
        }
    }
    let mut wrong = Vec::new();
    for (name, source) in cases {
        let result = check_module(&parse_module(&format!("module m\n{source}")).unwrap());
        let errors = result.diagnostics.iter().filter(|d| d.severity == "ERROR");
        let errors: Vec<_> = errors.map(|d| (&*d.code, &*d.symbol)).collect();
        if errors != [("RESERVED_SYMBOL", name)] {
            wrong.push(format!("{source}: {errors:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn pure_predicates_and_handlers_of_other_effects_keep_working() {
    for (items, value) in [
        (
            "type A = u64 where self < 10;
             fn f(x: A) -> u64 { x + 1 }
             fn main() -> u64 { f(6) }",
            "7",
        ),
        (
            "type A = str where Str.len(self) > 0;
             fn f(x: A) -> u64 { Str.len(x) }
             fn main() -> u64 { f(\"abc\") }",
            "3",
        ),
        (
            "struct P { x: u64, y: u64 }
             type A = P where self.x > 0;
             fn f(p: A) -> u64 { p.x }
             fn main() -> u64 { f(P { x: 4, y: 1 }) }",
            "4",
        ),
        (
            "type B = u64 where self < 10;
             type A = B where self < 5;
             fn f(x: A) -> u64 { x + 1 }
             fn main() -> u64 { f(4) }",
            "5",
        ),
        (
            "fn limit() -> u64 { 7 }
             type A = u64 where self < limit();
             fn f(x: A) -> u64 { x }
             fn main() -> u64 { f(6) }",
            "6",
        ),
        (
            "type A = u64 where self < 10;
             fn f<T>(v: T, x: A) -> u64 { x }
             fn main() -> u64 { f(true, 4) * 10 + f(\"a\", 5) }",
            "45",
        ),
        (
            "effect Disk { fn read(x: u64) -> u64; }
             fn work() -> u64 uses { Disk } { Disk.read(4) + 1 }
             fn main() -> u64 { handle work() with Disk { read(x) => x * 5, } }",
            "21",
        ),
    ] {
        engines::runs(&format!("module m\n{items}"), engines::ENGINES, value);
    }
    let tainted = "module m
        type K = Tainted<str> where Str.len(self) > 0;
        fn main() -> u64 { 1 }";
    support::cli(tainted, &["check"], 0);
}

#[test]
fn check_and_both_runners_reject_before_any_file_is_written() {
    let source = r#"module contract_effect

fn f() -> u64 uses { Fs }
    ensures |r| { Fs.write_text("contract_effect_probe.txt", "contract") || r == 42 }
{
    42
}

fn main() -> u64 uses { Fs } {
    let ok = Fs.write_text("contract_effect_probe.txt", "before");
    let x = f();
    let after = sanitize(Fs.read_text("contract_effect_probe.txt"));
    if ok && Str.eq(after, "contract") { x } else { 0 }
}
"#;
    let root = std::env::temp_dir().join(format!("axiom-contract-{}", std::process::id()));
    for args in [
        &["check", "contract_effect.ax"][..],
        &["run", "contract_effect.ax", "--seed", "0x2026"],
        &["run", "contract_effect.ax", "--jit", "--seed", "0x2026"],
    ] {
        fs::create_dir(&root).unwrap();
        fs::write(root.join("contract_effect.ax"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&root)
            .env("TMPDIR", &root)
            .args(args)
            .output()
            .unwrap();
        let written = root.join("contract_effect_probe.txt").try_exists().unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert!(!written, "{args:?} wrote the probe");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            report.contains("[CONTRACT_EFFECT] 4:19:"),
            "{args:?}: {report}"
        );
    }
}

#[test]
fn fix_does_not_grant_capabilities_or_mutability_to_contracts() {
    let source = r#"module demo
fn t(v: Vec<u64>) -> u64
    requires { Fs.write_text("probe", "x") }
    ensures |r| { if r == 0 { v.push(1); true } else { true } }
{ 0 }
fn main() -> u64 { 0 }
"#;
    let (out, _) = support::cli(source, &["fix", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["fixed_source"], source);
    assert_eq!(report["applied_fixes"], serde_json::json!([]));
    let diagnostics = report["final_check"]["tier0_diagnostics"]
        .as_array()
        .unwrap();
    for (line, col) in [(3, 16), (4, 31)] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d["code"] == "CONTRACT_EFFECT" && d["line"] == line && d["col"] == col),
            "{out}"
        );
    }
}
