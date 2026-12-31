use crate::engines;
use crate::support;

use axiom::check::{CheckResult, check_module};
use axiom::parser::parse_module;
use engines::{ALL, no_check, runs};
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
        "#Clock.now_ns() >= 0",
        "#Gpu.softmax(4) >= 0.0",
        "#Mem.live_allocs() >= 0",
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
        "if x > 0 { #let g = new Guard { n: x }; true } else { true }",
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
        while i < 3 decreases { #save(3 - i) } { i = i + 1; }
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

const FAILS: &str = "table T { n: u64 }
type Flag = bool;
fn div(a: u64, b: u64) -> u64 fails { Zero } { if b == 0 { fail Zero; } a / b }
fn half(x: u64) -> u64 { x / 2 }
fn ok(x: u64) -> Flag { x > 1 }
fn ap(g: fn(u64, u64) -> u64) -> u64 { g(6, 2) }
fn half_by(x: u64, g: fn(u64, u64) -> u64) -> u64 { g(x, 2) }";

fn with_item(item: &str) -> String {
    format!("module m\n{FAILS}\n{item}\nfn main() -> u64 {{ 1 }}")
}

#[test]
fn a_contract_runs_nothing_that_can_fail() {
    for item in [
        "fn f(x: u64) -> u64 fails { Zero } requires { div(10, x) > 1 } { x }",
        "fn f(x: u64) -> u64 fails { Zero } ensures |r| { div(10, x) > 1 } { x }",
        "fn f() -> u64 fails { Zero } { let mut i = 0; while i < 3 invariant { div(10, i) >= 0 } { i += 1; } i }",
        "fn f() -> u64 fails { Zero } { let mut i = 0; while i < 3 decreases { div(10, i) } { i += 1; } i }",
        "fn f(x: u64) -> u64 fails { Zero } requires { Range.new(1, 3).all(|k| div(10, k) > 1) } { x }",
        "fn f(x: u64) -> u64 fails { Zero } requires { half_by(x, div) > 0 } { x }",
        "fn f(x: u64) -> u64 fails { Zero } requires { if x == 0 { fail Zero; true } else { x > 1 } } { x }",
    ] {
        no_check(&with_item(item), "CONTRACT_EFFECT", "`Zero`");
    }
    let value = with_item("fn f() -> u64 { ap(div) }");
    no_check(
        &value,
        "UNDECLARED_FAILURE",
        "calling 'div' may fail with 'Zero'",
    );
}

#[test]
fn an_invariant_holds_or_does_not() {
    for (ty, clause) in [
        ("u64", "i"),
        ("str", "\"a\""),
        ("Option", "i < 9, Option<u64>.None"),
    ] {
        let item = format!(
            "fn f() -> u64 {{ let mut i = 0; while i < 3 invariant {{ {clause} }} {{ i += 1; }} i }}"
        );
        let words = format!("invariant clause must evaluate to bool, found {ty}");
        no_check(&with_item(&item), "CONTRACT_NOT_BOOL", &words);
    }
}

#[test]
fn old_asks_only_for_what_was_there_at_the_start() {
    for (name, body) in [
        (
            "n",
            "let mut n = 5; let mut i = 0; while i < 3 invariant { old(n) == 5 } { i += 1; n = 6; } i",
        ),
        (
            "n",
            "let n = 5; let mut i = 0; while i < 3 decreases { old(n) - i } { i += 1; } i",
        ),
        (
            "i",
            "let mut i = 0; while i < 3 invariant { old(i) <= i } { i += 1; } i",
        ),
        (
            "x",
            "let x = \"abc\"; let mut i = 0; while i < 3 invariant { Str.len(old(x)) == 3 } { i += 1; } i",
        ),
        (
            "k",
            "let k = x + 1; let mut i = 0; while i < 3 invariant { old(x + k) > 0 } { i += 1; } i",
        ),
        (
            "k",
            "let mut t = 0; for k in 0..2 { let mut i = 0; while i < 3 invariant { old(k) < 2 } { i += 1; } t += i; } t",
        ),
    ] {
        let source = with_item(&format!("fn f(x: u64) -> u64 {{ {body} }}"));
        no_check(
            &source,
            "OLD_OF_LOCAL",
            &format!("'{name}' did not exist then"),
        );
    }
}

#[test]
fn a_contract_that_only_observes_is_accepted() {
    for (item, value) in [
        (
            "fn f(x: u64) -> u64 requires { half(x) > 1 } ensures |r| { r == half(x) } { x / 2 } fn main() -> u64 { f(8) }",
            "4",
        ),
        (
            "fn f(x: u64) -> u64 requires { ok(x) } { x } fn main() -> u64 { f(3) }",
            "3",
        ),
        (
            "fn f(mut x: u64) -> u64 requires { x < 100 } ensures |r| { r == old(x) + 1 } { x += 1; x } fn main() -> u64 { let mut v = 1; f(mut v) * 10 + v }",
            "22",
        ),
        (
            "fn main() -> u64 { let mut i = 0; while i < 3 invariant { i <= 3 } { i += 1; } i }",
            "3",
        ),
        (
            "fn main() -> u64 fails { Zero } { div(10, 5) + ap(div) }",
            "5",
        ),
    ] {
        runs(&format!("module m\n{FAILS}\n{item}"), ALL, value);
    }
    // The proof of these is left to a run, which only the interpreter does.
    for (item, value) in [
        (
            "fn f(mut v: Vec<u64>) ensures { Range.new(0, v.len()).all(|i| v[i] == old(v[i])) } { } fn main() -> u64 { let mut v = [1]; f(mut v); 1 }",
            "1",
        ),
        (
            "fn f() uses { T } ensures { T.len() == old(T.len()) + 1 } { let k = T.insert(1); } fn main() -> u64 uses { T } { f(); T.len() }",
            "1",
        ),
        (
            "fn f(x: u64) -> u64 { let mut i = 0; while i < 3 invariant { i <= 3, old(x) == x } { i += 1; } i } fn main() -> u64 { f(4) }",
            "3",
        ),
    ] {
        runs(&format!("module m\n{FAILS}\n{item}"), &[&["run"]], value);
    }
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
        fn main() -> u64 { handle Str.len(sanitize(Fs.read_text("/etc/hosts"))) with Fs { } }"#;
    let mut cases = vec![("Fs", hidden.to_owned())];
    for name in [
        "AuditLog", "Clock", "Console", "Ffi", "Fs", "Gpu", "Io", "Mem", "Net", "Out", "Rand",
        "Task",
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
             fn main() -> u64 { f(new P { x: 4, y: 1 }) }",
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

fn contract_errors(item: &str) -> Vec<String> {
    check(item)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == "ERROR" && d.symbol == "f")
        .map(|d| d.code.to_string())
        .collect()
}

#[test]
fn an_ensures_result_cannot_shadow_a_parameter() {
    let item = "fn f(x: u64) -> u64 ensures |x| { x == 0 } { 0 }";
    assert_eq!(contract_errors(item), ["ENSURES_SHADOW"], "{item}");
    assert!(contract_errors("fn f(x: u64) -> u64 ensures |r| { r == x } { x }").is_empty());
}

#[test]
fn old_cannot_read_an_entry_parameter_hidden_by_a_closure_parameter() {
    let item = "fn f(x: u64) ensures { Range.new(0, 2).all(|x| old(x) == x) } {}";
    assert_eq!(contract_errors(item), ["OLD_SHADOW"], "{item}");
    let valid = "fn f(x: u64) ensures { Range.new(0, 2).all(|i| old(x) == x && i < 2) } {}";
    assert!(contract_errors(valid).is_empty(), "{valid}");
}

#[test]
fn function_and_loop_decreases_require_numeric_measures() {
    for item in [
        "fn f(n: u64) -> u64 decreases { n > 0 } { n }",
        "fn f(n: u64) -> u64 { let mut i = n; while i > 0 decreases { i > 0 } { i -= 1; } i }",
    ] {
        assert_eq!(contract_errors(item), ["TYPE_MISMATCH"], "{item}");
    }
    let valid = "fn f(n: u64) -> u64 decreases { n } {
        let mut i = n; while i > 0 decreases { i } { i -= 1; } i
    }";
    assert!(contract_errors(valid).is_empty(), "{valid}");
}

#[test]
fn old_follows_the_enclosing_contract_through_nested_blocks() {
    for clause in ["requires", "ensures"] {
        for body in [
            "old(x) == x",
            "if true { old(x) == x } else { false }",
            "if true { let y = old(x); y == x } else { false }",
        ] {
            let item = format!("fn f(x: u64) {clause} {{ {body} }} {{}}");
            assert!(contract_errors(&item).is_empty(), "{item}");
        }
    }
    let outside = "fn f(x: u64) -> u64 { if true { old(x) } else { x } }";
    assert_eq!(contract_errors(outside), ["OLD_OUTSIDE_CONTRACT"]);
}
