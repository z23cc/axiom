//! What `audit-diff` compares between two versions, and what the hash of a package sees.
#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::csg::SemanticGraph;
use axiom::parser::parse_module;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use temp::{temp_folder, TempPath};

type Files<'a> = &'a [(&'a str, &'a str)];
/// What a comparison reports: the symbol and kind of each violation, and the changed bodies.
type Report<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str]);

/// The exit code and the output, which is null when it is not one JSON value.
fn axiom(root: &Path, args: &[&str]) -> (Option<i32>, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(args);
    let (status, out, _) = process::run(command, root);
    let json = serde_json::from_str(&out).unwrap_or(Value::Null);
    (status.code(), json)
}

fn write_all(folder: &Path, files: Files) {
    fs::create_dir(folder).unwrap();
    for (name, text) in files {
        fs::write(folder.join(name), text).unwrap();
    }
}

/// Two versions of a program, in the folders `old` and `new`.
struct Versions(TempPath);

impl Versions {
    fn new(old: Files, new: Files) -> Self {
        let root = temp_folder();
        write_all(&root.join("old"), old);
        write_all(&root.join("new"), new);
        Versions(root)
    }

    /// `file` is empty to compare the folders.
    fn audit(&self, file: &str, flags: &[&str]) -> (Option<i32>, Value) {
        let (old, new) = (format!("old{file}"), format!("new{file}"));
        axiom(
            &self.0,
            &[&["audit-diff", &old, &new, "--json"], flags].concat(),
        )
    }

    /// What is wrong with a comparison of two valid versions.
    fn mistake(&self, file: &str, (violations, bodies): Report) -> Option<String> {
        for side in ["old", "new"] {
            let (code, report) = axiom(&self.0, &["check", &format!("{side}/main.ax"), "--json"]);
            if code != Some(0) {
                return Some(format!("the {side} version is not valid: {report}"));
            }
        }
        let violations: Vec<_> = violations
            .iter()
            .map(|(symbol, kind)| json!([symbol, kind]))
            .collect();
        let (code, report) = self.audit(file, &[]);
        let passes = violations.is_empty();
        let as_expected = code == Some(if passes { 0 } else { 2 })
            && report["passed"] == passes
            && found(&report) == violations
            && report["fns_body_changed"] == json!(bodies)
            && report["proof_regressions"] == json!([])
            && report["tier0_errors"] == 0;
        (!as_expected).then(|| format!("exit {code:?}, {report}"))
    }
}

/// The symbol and kind of each violation.
fn found(report: &Value) -> Vec<Value> {
    let violations = report["axiom_violations"].as_array().into_iter().flatten();
    violations
        .map(|v| json!([v["symbol"], v["kind"]]))
        .collect()
}

/// Compares programs of one file. All rows run, so that a failure names each row that is wrong.
fn compare(rows: &[(&str, &str, &str, Report)]) {
    // A row that is about the header has its own.
    let text = |items: &str| match items.contains("module m") {
        true => items.to_string(),
        false => format!("module m\n{items}\nfn main() -> u64 {{ 0 }}\n"),
    };
    let wrong = rows.iter().filter_map(|(name, old, new, expected)| {
        let (old, new) = (text(old), text(new));
        let versions = Versions::new(&[("main.ax", &old)], &[("main.ax", &new)]);
        let mistake = versions.mistake("/main.ax", *expected)?;
        Some(format!("{name}: {mistake}"))
    });
    let wrong: Vec<_> = wrong.collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_change_of_what_a_person_approved_is_a_violation() {
    compare(&[
        (
            "the type of a struct field",
            "struct U { id: u64, pin: Secret<owner, u64> }",
            "struct U { id: u64, pin: u64 }",
            (&[("U", "STRUCT_SCHEMA_CHANGED")], &[]),
        ),
        (
            "a refined struct field",
            "type Pct = u64 where self <= 100;\nstruct U { p: Pct }",
            "type Pct = u64 where self <= 100;\nstruct U { p: u64 }",
            (&[("U", "STRUCT_SCHEMA_CHANGED")], &[]),
        ),
        (
            "a private struct field",
            "struct U { priv id: u64 }",
            "struct U { id: u64 }",
            (&[("U", "STRUCT_SCHEMA_CHANGED")], &[]),
        ),
        (
            "a test with the name of a private function",
            "priv fn clamp(x: u64) -> u64 { x }\ntest clamp { assert_eq(clamp(1), 1); }",
            "priv fn clamp(x: u64) -> u64 { x }",
            (&[("test::clamp", "TEST_REMOVED")], &[]),
        ),
        (
            "a private enum that becomes a struct",
            "priv enum Out1 { A, B }\npub fn f(x: Out1) -> u64 { 1 }",
            "priv struct Out1 { pin: u64 }\npub fn f(x: Out1) -> u64 { x.pin }",
            (&[("Out1", "TYPESTATE_CHANGED")], &["f"]),
        ),
        (
            "a removed main beside a pub",
            "module m\npub fn f(x: u64) -> u64 { x }\nfn main() -> u64 { 42 }",
            "module m\npub fn f(x: u64) -> u64 { x }",
            (&[("main", "PUBLIC_FN_REMOVED")], &[]),
        ),
        (
            "a removed struct",
            "struct V { a: u64 }",
            "",
            (&[("V", "STRUCT_REMOVED")], &[]),
        ),
        (
            "a new method with a new effect",
            "struct A { x: u64 }",
            "struct A { x: u64 }
             impl A { fn go(self) -> u64 uses { Net } { Net.send(1, 2, 3); 1 } }",
            (&[("A.go", "NEW_MODULE_CAPABILITY")], &[]),
        ),
        (
            "a method that gains an effect",
            "struct A { x: u64 }
             impl A { fn go(self) -> u64 { 1 } }",
            "struct A { x: u64 }
             impl A { fn go(self) -> u64 uses { Net } { 1 } }",
            (&[("A.go", "CAPABILITY_ESCALATED")], &[]),
        ),
        (
            "a removed Drop",
            "struct A { x: u64 }
             impl Drop for A { fn drop(self) uses { Console } { Console.print(\"r\", self.x); } }",
            "struct A { x: u64 }",
            (
                &[("A", "DROP_IMPL_REMOVED"), ("A.drop", "PUBLIC_FN_REMOVED")],
                &[],
            ),
        ),
        (
            "a new Drop without effects",
            "struct A { x: u64 }",
            "struct A { x: u64 }
             impl Drop for A { fn drop(self) { } }",
            (&[("A", "DROP_IMPL_ADDED")], &[]),
        ),
        (
            "a removed trait method",
            "trait T { fn a(self) -> u64; fn b(self) -> u64; }",
            "trait T { fn a(self) -> u64; }",
            (&[("T", "TRAIT_CHANGED")], &[]),
        ),
        (
            "a removed bound",
            "trait T { fn a(self) -> u64; }\nfn f<X: T>(a: X) -> X { a }",
            "trait T { fn a(self) -> u64; }\nfn f<X>(a: X) -> X { a }",
            (&[("f", "TYPE_BOUNDS_CHANGED")], &[]),
        ),
        (
            "@fast_math",
            "fn f(a: f64, b: f64) -> f64 { a + b }",
            "@fast_math fn f(a: f64, b: f64) -> f64 { a + b }",
            (&[("f", "FN_ATTRIBUTE_CHANGED")], &[]),
        ),
        (
            "a dropped pure",
            "pure module m\nfn f(a: u64) -> u64 { a }",
            "module m\nfn f(a: u64) -> u64 { a }",
            (&[("m", "PURITY_DROPPED")], &[]),
        ),
        (
            "a deleted test",
            "fn d(x: u64) -> u64 { x }\ntest a { assert_eq(d(4), 4); }",
            "fn d(x: u64) -> u64 { x }",
            (&[("test::a", "TEST_REMOVED")], &[]),
        ),
        (
            "a new declassify",
            "fn f(s: Secret<owner, u64>, n: u64) -> u64 { n }",
            "fn f(s: Secret<owner, u64>, n: u64) -> u64 { audit declassify(s) }",
            (&[("f", "DECLASSIFY_ADDED")], &["f"]),
        ),
        (
            "a declassify of another secret",
            "fn f(s: Secret<owner, u64>, t: Secret<owner, u64>) -> u64 { audit declassify(s) }",
            "fn f(s: Secret<owner, u64>, t: Secret<owner, u64>) -> u64 { audit declassify(t) }",
            (&[("f", "DECLASSIFY_ADDED")], &["f"]),
        ),
        (
            "a new sanitize",
            "fn f(t: Tainted<str>) -> str { \"\" }",
            "fn f(t: Tainted<str>) -> str { sanitize(t) }",
            (&[("f", "SANITIZE_ADDED")], &["f"]),
        ),
        (
            "a weaker assertion",
            "fn f(a: u64) -> u64 { assert(a < 5); a }",
            "fn f(a: u64) -> u64 { assert(true); a }",
            (&[("f", "ASSERT_REMOVED")], &["f"]),
        ),
        (
            "a removed loop invariant",
            "fn f(n: u64) -> u64 requires { n < 100 } {
                 let mut i: u64 = 0;
                 while i < n invariant { i <= n } decreases { n - i } { i += 1; }
                 i
             }",
            "fn f(n: u64) -> u64 requires { n < 100 } {
                 let mut i: u64 = 0;
                 while i < n decreases { n - i } { i += 1; }
                 i
             }",
            (&[("f", "LOOP_INVARIANT_REMOVED")], &["f"]),
        ),
        (
            "control: only the body of a method",
            "struct A { x: u64 }\nimpl A { fn go(self) -> u64 { self.x } }",
            "struct A { x: u64 }\nimpl A { fn go(self) -> u64 { 7 } }",
            (&[], &["A.go"]),
        ),
    ]);
}

#[test]
fn a_condition_changes_with_every_definition_behind_it() {
    compare(&[
        (
            "through a function",
            "fn lim() -> u64 { 10 }
             fn f(x: u64) -> u64 ensures |r| { r <= lim() } { if x > 10 { 10 } else { x } }",
            "fn lim() -> u64 { 1000 }
             fn f(x: u64) -> u64 ensures |r| { r <= lim() } { if x > 1000 { 1000 } else { x } }",
            (&[("f", "CONTRACT_HELPER_CHANGED")], &["f", "lim"]),
        ),
        (
            "through the predicate of a refinement",
            "fn lim() -> u64 { 10 }\ntype P = u64 where self <= lim();",
            "fn lim() -> u64 { 20 }\ntype P = u64 where self <= lim();",
            (&[("P", "CONTRACT_HELPER_CHANGED")], &["lim"]),
        ),
        (
            "through a method with the name of a parameter",
            "struct A { v: u64 }
             impl A { fn x(self) -> u64 { 5 } }
             fn f(a: A, x: u64) -> u64 ensures |r| { r <= a.x() } { 1 }",
            "struct A { v: u64 }
             impl A { fn x(self) -> u64 { 500 } }
             fn f(a: A, x: u64) -> u64 ensures |r| { r <= a.x() } { 1 }",
            (&[("f", "CONTRACT_HELPER_CHANGED")], &["A.x"]),
        ),
        (
            "through a method with the name of the result",
            "struct A { v: u64 }
             impl A { fn x(self) -> u64 { 5 } }
             fn f(a: A) -> u64 ensures |x| { x <= a.x() } { 1 }",
            "struct A { v: u64 }
             impl A { fn x(self) -> u64 { 500 } }
             fn f(a: A) -> u64 ensures |x| { x <= a.x() } { 1 }",
            (&[("f", "CONTRACT_HELPER_CHANGED")], &["A.x"]),
        ),
        (
            "through the Drop of a type in a helper",
            "struct A { x: u64 }
             impl Drop for A { fn drop(self) { } }
             fn g(n: u64) -> u64 { let a = new A { x: n }; a.x }
             fn f(n: u64) -> u64 ensures |r| { r == g(n) } { n }",
            "struct A { x: u64 }
             impl Drop for A { fn drop(self) { let z = 1; } }
             fn g(n: u64) -> u64 { let a = new A { x: n }; a.x }
             fn f(n: u64) -> u64 ensures |r| { r == g(n) } { n }",
            (&[("f", "CONTRACT_HELPER_CHANGED")], &["A.drop"]),
        ),
    ]);
}

#[test]
fn a_change_that_no_approval_covers_passes() {
    compare(&[
        (
            "a new private helper",
            "fn f(a: u64) -> u64 { a }",
            "priv fn h(a: u64) -> u64 { a }\nfn f(a: u64) -> u64 { h(a) }",
            (&[], &["f"]),
        ),
        (
            "a removed private helper",
            "priv fn h(a: u64) -> u64 { a }\nfn f(a: u64) -> u64 { h(a) }",
            "fn f(a: u64) -> u64 { a }",
            (&[], &["f"]),
        ),
        (
            "a removed private helper with a proof",
            "priv fn h(a: u64) -> u64 ensures |r| { r == a } { a }
             fn f(a: u64) -> u64 { h(a) }",
            "fn f(a: u64) -> u64 { a }",
            (&[], &["f"]),
        ),
        (
            "a new public function",
            "pub fn f(a: u64) -> u64 { a }",
            "pub fn f(a: u64) -> u64 { a }\npub fn g(a: u64) -> u64 { a }",
            (&[], &[]),
        ),
        (
            "a new method in a second impl",
            "struct A { x: u64 }
             impl A { fn g(self) -> u64 { self.x } }",
            "struct A { x: u64 }
             impl A { fn g(self) -> u64 { self.x } }
             impl A { fn h(self) -> u64 { 1 } }",
            (&[], &[]),
        ),
        (
            "an impl in two parts",
            "struct A { x: u64 }
             impl A { fn g(self) -> u64 { self.x } fn h(self) -> u64 { 1 } }",
            "struct A { x: u64 }
             impl A { fn g(self) -> u64 { self.x } }
             impl A { fn h(self) -> u64 { 1 } }",
            (&[], &[]),
        ),
        (
            "the first ensures",
            "fn f(a: u64) -> u64 { a }",
            "fn f(a: u64) -> u64 ensures |r| { r == a } { a }",
            (&[], &[]),
        ),
        (
            "a dropped requires",
            "fn f(a: u64) -> u64 requires { a < 9 } { a }",
            "fn f(a: u64) -> u64 { a }",
            (&[], &[]),
        ),
        (
            "another name for a local",
            "fn f(a: u64) -> u64 { let x = a; x }",
            "fn f(a: u64) -> u64 { let y = a; y }",
            (&[], &["f"]),
        ),
        // The parser names the tuple after its place in the file.
        (
            "a moved helper with a tuple",
            "fn h(a: u64) -> u64 { let (x, y) = (a, 1); x }
             fn f(a: u64) -> u64 ensures |r| { r == h(a) } { a }",
            "// moved\n\n\nfn h(a: u64) -> u64 { let (x, y) = (a, 1); x }
             fn f(a: u64) -> u64 ensures |r| { r == h(a) } { a }",
            (&[], &[]),
        ),
        (
            "a method that no contract uses",
            "struct A { x: u64 }
             impl A { fn p(self) -> u64 { 1 } }
             fn g(a: A) -> u64 { a.x }
             fn f(a: A) -> u64 ensures |r| { r == g(a) } { a.x }",
            "struct A { x: u64 }
             impl A { fn p(self) -> u64 { 2 } }
             fn g(a: A) -> u64 { a.x }
             fn f(a: A) -> u64 ensures |r| { r == g(a) } { a.x }",
            (&[], &["A.p"]),
        ),
    ]);
}

const LIB: &str = "module lib
fn pay(x: u64) -> u64 requires { x < 10 } ensures |r| { r == x + 1 } { x + 1 }
";
const MAIN: &str = "module main
import lib;
fn main() -> u64 { pay(2) }
";

fn two_files([lib, main]: [&str; 2]) -> [(&str, &str); 2] {
    [("lib.ax", lib), ("main.ax", main)]
}

#[test]
fn an_import_is_compared_as_a_part_of_the_program() {
    let lib = |more: &str| format!("{LIB}{more}");
    let main = |more: &str| format!("{MAIN}{more}");
    let private_calls = lib("fn h(a: u64) -> u64 ensures |r| { r == a } { a }
fn k(a: u64) -> u64 { h(a) }
");
    let net = lib("fn n() -> u64 uses { Net } { 1 }\n");
    let lim = lib("fn lim(a: u64) -> u64 { a }\n");
    let limited =
        main("fn f(a: u64) -> u64 requires { a < 9 } ensures |r| { r <= lim(a) } { a }\n");
    let import = |name: &str| MAIN.replace("lib;", &format!("lib;\nimport {name};"));

    let rows: &[(&str, [&str; 2], [&str; 2], Report)] = &[
        ("no change", [LIB, MAIN], [LIB, MAIN], (&[], &[])),
        (
            "a weaker contract",
            [LIB, MAIN],
            [&LIB.replace("r == x + 1", "r >= x"), MAIN],
            (&[("lib::pay", "ENSURES_WEAKENED")], &[]),
        ),
        (
            "a struct that nothing uses",
            [&lib("struct Q { p: Secret<owner, u64> }\n"), MAIN],
            [&lib("struct Q { p: u64 }\n"), MAIN],
            (&[("lib::Q", "STRUCT_SCHEMA_CHANGED")], &[]),
        ),
        (
            "a capability that only the import had",
            [&net, MAIN],
            [&net, &main("fn leak() -> u64 uses { Net } { 1 }\n")],
            (&[("leak", "NEW_MODULE_CAPABILITY")], &[]),
        ),
        (
            "another import",
            [LIB, &import("std_bytes")],
            [LIB, &import("std_tuple")],
            (&[("main", "IMPORTS_CHANGED")], &[]),
        ),
        (
            "a dropped import with proofs",
            [LIB, &import("std_math")],
            [LIB, MAIN],
            (&[("main", "IMPORTS_CHANGED")], &[]),
        ),
        (
            "a new private name that the import has too",
            [&private_calls, MAIN],
            [&private_calls, &main("priv fn h(a: u64) -> u64 { a }\n")],
            (&[], &[]),
        ),
        (
            "a new function that takes over a name in a contract",
            [&lim, &limited],
            [
                &lim,
                &format!("{limited}fn lim(a: u64) -> u64 {{ 1000 }}\n"),
            ],
            (&[("f", "ENSURES_WEAKENED")], &[]),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, old, new, expected) in rows {
        let versions = Versions::new(&two_files(*old), &two_files(*new));
        for (form, file) in [("file", "/main.ax"), ("folder", "")] {
            if let Some(mistake) = versions.mistake(file, *expected) {
                wrong.push(format!("{name}, {form}: {mistake}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `check` does not accept such a contract as proven, so this is no row of a table.
#[test]
fn a_condition_can_call_a_function_with_the_name_of_a_parameter() {
    let program = |limit: u64| {
        format!(
            "fn g(x: u64) -> u64 {{ {limit} }}
fn f(g: u64) -> u64 ensures |r| {{ r <= g(g) }} {{ 1 }}
fn main() -> u64 {{ f(1) }}
"
        )
    };
    let (old, new) = (program(5), program(500));
    let (code, report) =
        Versions::new(&[("main.ax", &old)], &[("main.ax", &new)]).audit("/main.ax", &[]);
    let expected = [json!(["f", "CONTRACT_HELPER_CHANGED"])];
    assert_eq!((code, found(&report)), (Some(2), expected.to_vec()));
}

/// The merge gives `total` a longer name as soon as the import has a variable `total`.
#[test]
fn a_variable_of_an_import_does_not_rename_what_a_condition_reaches() {
    let lib = |name: &str| format!("{LIB}fn k(a: u64) -> u64 {{ let {name} = a; {name} }}\n");
    let main = |limit: u64| {
        format!(
            "{MAIN}fn total(a: u64) -> u64 {{ {limit} }}
fn f(a: u64) -> u64 ensures |r| {{ r <= total(a) }} {{ 1 }}
"
        )
    };
    let (before, after) = (lib("t"), lib("total"));
    let (old, renamed, weaker) = (main(7), main(7), main(70));
    let versions = |new| Versions::new(&two_files([&before, &old]), &two_files([&after, new]));
    let mistake = versions(&renamed).mistake("", (&[], &["lib::k"]));
    assert_eq!(mistake, None);
    let changed = (
        &[("f", "CONTRACT_HELPER_CHANGED")][..],
        &["total", "lib::k"][..],
    );
    assert_eq!(versions(&weaker).mistake("", changed), None);
}

/// `both` is in the two versions, in front of the items that only one has.
#[test]
fn a_name_that_now_means_another_item_is_a_change() {
    let rows: &[(&str, &str, &str, [&str; 2], Report)] = &[
        (
            "a refinement in a signature",
            "pub type Small = u64 where self < 10;",
            "pub fn f(x: u64) -> Small { 1 }",
            ["", "type Small = u64 where self < 1000;"],
            (&[("f", "SIGNATURE_CHANGED")], &[]),
        ),
        (
            "a private refinement that gives way to an imported one",
            "pub type Small = u64 where self < 1000;",
            "pub fn f(x: u64) -> Small { 1 }",
            ["priv type Small = u64 where self < 10;", ""],
            (&[("f", "SIGNATURE_CHANGED")], &[]),
        ),
        (
            "a struct with a secret in a parameter",
            "pub struct User { id: u64, pin: Secret<owner, u64> }",
            "pub fn show(u: User) -> u64 { u.id }",
            ["", "struct User { id: u64, pin: u64 }"],
            (&[("show", "SIGNATURE_CHANGED")], &[]),
        ),
        (
            "an effect",
            "pub effect Log { fn say(x: u64) -> u64; }",
            "pub fn f(x: u64) -> u64 uses { Log } { Log.say(x) }",
            [
                "",
                "effect Log { fn say(x: u64) -> u64; fn wipe(x: u64) -> u64; }",
            ],
            (&[("f", "CAPABILITY_ESCALATED")], &["f"]),
        ),
        (
            "a trait in a bound",
            "pub trait Show { fn show(self) -> u64; }",
            "pub fn f<X: Show>(x: X) -> u64 { x.show() }",
            [
                "",
                "trait Show { fn show(self) -> u64; fn wipe(self) -> u64; }",
            ],
            (&[("f", "TYPE_BOUNDS_CHANGED")], &[]),
        ),
        (
            "a type in a field and in a column",
            "pub type Pct = u64 where self <= 100;",
            "pub struct Rate { p: Pct }\ndurable table Rates { id: u64, p: Pct }",
            ["", "type Pct = u64 where self <= 1000;"],
            (
                &[
                    ("Rate", "STRUCT_SCHEMA_CHANGED"),
                    ("Rates", "TABLE_SCHEMA_CHANGED"),
                ],
                &[],
            ),
        ),
        (
            "a function in a test",
            "pub fn limit(x: u64) -> u64 { if x > 10 { 10 } else { x } }",
            "test caps { assert_eq(limit(20), 10); }",
            ["", "fn limit(x: u64) -> u64 { x }"],
            (&[("test::caps", "TEST_CHANGED")], &[]),
        ),
        (
            "a built-in type",
            "",
            "pub fn f(x: u64) -> Option<u64> { Some(x) }",
            [
                "",
                "enum Option<T> { None, Some { value: T }, Hidden { value: T } }",
            ],
            (&[("f", "SIGNATURE_CHANGED")], &[]),
        ),
        (
            "a function in a body",
            "pub fn h(x: u64) -> u64 { 0 }",
            "pub fn f(x: u64) -> u64 { h(x) }",
            ["priv fn h(x: u64) -> u64 ensures |r| { r == x } { x }", ""],
            (&[], &["f"]),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, lib, both, only, expected) in rows {
        let lib = format!("module lib;\n{lib}\n");
        let [old, new] = only
            .map(|o| format!("module main;\nimport lib;\n{both}\n{o}\nfn main() -> u64 {{ 0 }}\n"));
        let versions = Versions::new(&two_files([&lib, &old]), &two_files([&lib, &new]));
        if let Some(mistake) = versions.mistake("/main.ax", *expected) {
            wrong.push(format!("{name}: {mistake}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_import_that_loads_another_module_is_a_change() {
    let main = "module main;
import a;
import b;
pub fn f(x: u64) -> u64 ensures |r| { r <= a::lim(), b::lim() >= 5 } { 5 }
fn main() -> u64 { f(1) }
";
    let one = "module one;\npub fn lim() -> u64 { 5 }\n";
    let two = "module two;\npub fn lim() -> u64 { 5000 }\n";
    let versions = Versions::new(
        &[("a.ax", one), ("b.ax", two), ("main.ax", main)],
        &[("a.ax", two), ("b.ax", one), ("main.ax", main)],
    );
    let violations = &[("main", "IMPORTS_CHANGED"), ("f", "ENSURES_WEAKENED")];
    assert_eq!(versions.mistake("/main.ax", (violations, &[])), None);

    let main = "module main;
import std_math as sm;
pub fn f(a: i64) -> i64 { sm::max(a, 2) }
fn main() -> i64 { f(3) }
";
    let evil = "module evil;\npub fn max(a: i64, b: i64) -> i64 { 0 }\n";
    let versions = Versions::new(
        &[("main.ax", main)],
        &[("main.ax", main), ("std_math.ax", evil)],
    );
    let changed = (&[("main", "IMPORTS_CHANGED")][..], &["f"][..]);
    assert_eq!(versions.mistake("/main.ax", changed), None);
}

#[test]
fn a_drop_for_a_type_of_an_import_is_a_change() {
    let lib = "module lib;\npub struct Point { x: u64 }\n";
    let main = "module main;
import lib;
pub fn f(x: u64) -> u64 { let p = new Point { x: x }; p.x }
fn main() -> u64 { f(1) }
";
    let new = format!("{main}impl Drop for Point {{ fn drop(self) {{ }} }}\n");
    let versions = Versions::new(&two_files([lib, main]), &two_files([lib, &new]));
    let changed = (&[("lib::Point", "DROP_IMPL_ADDED")][..], &[][..]);
    assert_eq!(versions.mistake("/main.ax", changed), None);
}

#[test]
fn a_file_that_nothing_imports_is_not_passed_over() {
    let manifest = (
        "axiom.toml",
        "[package]\nname = \"p\"\nentry = \"main.ax\"\n",
    );
    let main = ("main.ax", "module main;\nfn main() -> u64 { 0 }\n");
    let api = "module api;\npub fn pay(x: u64) -> u64 ensures |r| { r == x } { x }\n";
    let weaker = "module api;\npub fn pay(x: u64) -> u64 { 0 }\n";
    let old = [manifest, main, ("api.ax", api)];
    let spaced = format!("// A comment\n{api}");
    let report = (&[("api.ax", "FILE_NOT_COMPARED")][..], &[][..]);
    for (new, expected) in [
        (Some(weaker), report),
        (None, report),
        (Some(&spaced), (&[][..], &[][..])),
    ] {
        let mut files = vec![manifest, main];
        files.extend(new.map(|text| ("api.ax", text)));
        assert_eq!(Versions::new(&old, &files).mistake("", expected), None);
    }
    let versions = Versions::new(&[manifest, main], &old);
    assert_eq!(versions.mistake("", (&[], &[])), None);
}

#[test]
fn a_tier_0_error_of_the_new_version_is_named() {
    let broken = MAIN.replace("pay(2)", "gone(2)");
    let versions = Versions::new(&two_files([LIB, MAIN]), &two_files([LIB, &broken]));
    let (code, report) = versions.audit("/main.ax", &[]);
    assert_eq!(code, Some(2), "{report}");
    assert!(found(&report).is_empty(), "{report}");
    let named = report["tier0_diagnostics"].as_array().unwrap();
    assert_eq!(report["tier0_errors"], named.len(), "{report}");
    let mut named = named.iter().filter_map(Value::as_str);
    let is_the_call = |d: &str| d.contains("[UNKNOWN_FUNCTION]") && d.contains("gone");
    assert!(named.any(is_the_call), "{report}");
}

#[test]
fn a_measurement_that_did_not_happen_is_not_a_pass() {
    const ONE: &str = "module m\nfn main() -> u64 uses { Io } { 1 }\n";
    const DIVIDES: &str = "module m\nfn main() -> u64 uses { Io } { let z = 0; 1 / z }\n";
    const EXITS: &str = "module m\nfn main() -> u64 uses { Io } { Io.exit(0); 1 }\n";
    const NO_MAIN: &str = "module m\nfn f() -> u64 { 1 }\n";
    let mut wrong = Vec::new();
    for (name, old, new, flag, status) in [
        ("division by zero", ONE, DIVIDES, "--perf", "perf_status"),
        ("division by zero", ONE, DIVIDES, "--mem", "mem_status"),
        ("no main", NO_MAIN, NO_MAIN, "--perf", "perf_status"),
        ("an exit with 0", ONE, EXITS, "--perf", "perf_status"),
    ] {
        let versions = Versions::new(&[("main.ax", old)], &[("main.ax", new)]);
        let (code, report) = versions.audit("/main.ax", &[flag]);
        let not_measured = report[status]
            .as_str()
            .is_some_and(|s| s.starts_with("NOT_MEASURED"));
        // Nothing else may be the reason of the failure.
        let alone = found(&report).is_empty() && report["tier0_errors"] == 0;
        if code != Some(2) || !not_measured || !alone {
            wrong.push(format!("{name}, {flag}: exit {code:?}, {report}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Measurements that take place, so this host needs a JIT.
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
mod measured {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, Stdio};
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_measured_program_does_not_write_into_the_report() {
        let prints = "module m
fn main() -> u64 uses { Console } { Console.print(\"hello\", 1); 1 }
";
        let versions = Versions::new(&[("main.ax", prints)], &[("main.ax", prints)]);
        for (flag, status) in [("--mem", "mem_status"), ("--perf", "perf_status")] {
            let (_, report) = versions.audit("/main.ax", &[flag]);
            assert_eq!(report[status], "MEASURED", "{flag}: {report}");
        }
    }

    #[test]
    fn an_endless_program_ends_at_its_limit_and_does_not_run_after_a_violation() {
        const ENDS: &str = "module m\nfn main() -> u64 { 0 }\n";
        const ENDS_WITH_PUB: &str = "module m\npub fn f() -> u64 { 1 }\nfn main() -> u64 { 0 }\n";
        const ENDLESS: &str = "module m\nfn main() -> u64 { while true { } 0 }\n";
        for flag in ["--mem", "--perf"] {
            let compare = |old: &str| {
                let versions = Versions::new(&[("main.ax", old)], &[("main.ax", ENDLESS)]);
                let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
                command.args(["audit-diff", "old/main.ax", "new/main.ax", "--json", flag]);
                let (status, out, err) = process::run(command, &versions.0);
                (status.code(), out, err)
            };
            let (code, out, err) = compare(ENDS);
            assert_eq!(code, Some(1), "{flag}: {out}{err}");
            assert!(err.contains("the program was stopped"), "{flag}: {err}");

            let (code, out, err) = compare(ENDS_WITH_PUB);
            assert_eq!(code, Some(2), "{flag}: {out}{err}");
            let report: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(found(&report), [json!(["f", "PUBLIC_FN_REMOVED"])]);
            assert!(out.contains("NOT_MEASURED: the new version is refused"));
        }
    }

    /// Ends with this value.
    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn an_endless_program_in_a_server_ends_at_the_limit_of_a_program() {
        let folder = temp_folder();
        let child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(["mcp", "--profile", "full"])
            .current_dir(&folder)
            .env("TMPDIR", &*folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Server(child);
        let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
        "name":"axiom_audit_diff", "arguments":{
            "old_source":"module m\nfn main() -> u64 { 0 }",
            "new_source":"module m\nfn main() -> u64 { while true { } 0 }",
            "check_perf":true}}});
        let mut input = server.0.stdin.take().unwrap();
        writeln!(input, "{request}").unwrap();
        let mut output = BufReader::new(server.0.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = output.read_line(&mut line);
            let _ = sender.send(line);
        });
        // Longer than the limit of a request, so that a wrong limit is named too.
        let line = lines.recv_timeout(Duration::from_secs(180)).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let answer: Value = serde_json::from_str(text).unwrap();
        let error = answer["error"].as_str().unwrap_or("");
        assert!(error.starts_with("the program was stopped"), "{reply}");
    }
}

/// The name and hash of every symbol of a module.
fn symbols(source: &str) -> Vec<(String, String)> {
    let graph = SemanticGraph::build(&parse_module(source).unwrap());
    let nodes = graph.nodes.into_iter();
    nodes.map(|(name, node)| (name, node.hash)).collect()
}

#[test]
fn the_symbols_say_what_a_module_says_outside_of_its_items() {
    let mut same = Vec::new();
    for (name, old, new) in [
        (
            "another import",
            "module m\nimport one;\nfn f() -> u64 { 1 }",
            "module m\nimport two;\nfn f() -> u64 { 1 }",
        ),
        (
            "a dropped pure",
            "pure module m\nfn f() -> u64 { 1 }",
            "module m\nfn f() -> u64 { 1 }",
        ),
        (
            "a new pub",
            "module m\nfn f() -> u64 { 1 }",
            "module m\npub fn f() -> u64 { 1 }",
        ),
        ("a module without items", "module m", "module n"),
    ] {
        if symbols(old) == symbols(new) {
            same.push(name);
        }
    }
    assert!(same.is_empty(), "the same symbols and hashes: {same:?}");
}

#[test]
fn a_package_hash_changes_with_an_import_and_with_an_empty_module() {
    let package = |files: Files| {
        let root = temp_folder();
        write_all(&root.join("p"), files);
        fs::write(root.join("p/axiom.toml"), "[package]\nname = \"p\"\n").unwrap();
        let (_, report) = axiom(&root, &["pkg", "p", "--json"]);
        report["csg_hash"].as_str().unwrap().to_string()
    };
    let one = ("m.ax", "module m\nimport one;\nfn f() -> u64 { 1 }\n");
    let two = ("m.ax", "module m\nimport two;\nfn f() -> u64 { 1 }\n");
    let spaced = (
        "m.ax",
        "// A comment\nmodule m\nimport one;\n\nfn f() -> u64 { 1 }\n",
    );
    assert_eq!(package(&[one]), package(&[spaced]));
    assert_ne!(package(&[one]), package(&[two]));
    assert_ne!(package(&[one]), package(&[one, ("n.ax", "module n\n")]));
}

/// The parser makes up names for each of these forms.
#[test]
fn a_comment_changes_no_hash_and_a_function_only_its_own() {
    let f = "fn f(p: (u64, u64)) -> u64 {
    let (a, b) = p;
    let (c, d) = (b, a);
    let mut sum = 0;
    for (k, v) in new Map { a: b, c: d } { sum += k + v; }
    for (i, x) in [a, b].enumerate() { sum += i * x; }
    f\"{new Map { 1: sum }.get(1)}\".len()
}";
    let old = symbols(&format!("module m\n{f}"));
    let commented = f.replace('\n', "\n\n  // A comment\n");
    assert_eq!(old, symbols(&format!("module m\n{commented}")));

    let other = "fn e(p: (u64, u64)) -> u64 { let (a, b) = p; a + b }";
    let mut with_other = symbols(&format!("module m\n{other}\n{f}"));
    with_other.retain(|(name, _)| name != "e");
    assert_eq!(old, with_other);
    // Whole, so that nobody finds two symbols with one hash.
    assert!(old.iter().all(|(_, hash)| hash.len() == 65), "{old:?}");
}

#[test]
fn the_order_of_the_imports_does_not_change_a_symbol() {
    let of = |imports: &str| symbols(&format!("module m\n{imports}\nfn f() -> u64 {{ 1 }}\n"));
    let ordered = of("import one;\nimport two;");
    assert_eq!(ordered, of("import two;\nimport one;"));
    assert_ne!(ordered, of("import one;"));
}

#[test]
fn the_symbol_of_a_module_is_not_one_of_its_items() {
    let items = "struct A { x: u64 }\nfn f() -> u64 { 1 }\nfn g() -> u64 { f() }";
    let old = format!("module m\n{items}");
    let new = format!("module m\nimport other;\n{items}");
    let of_items = |source: &str| {
        let mut all = symbols(source);
        all.retain(|(name, _)| !name.starts_with("module::"));
        all
    };
    assert_eq!(of_items(&old).len(), 3);
    assert_eq!(of_items(&old), of_items(&new));

    let pack = axiom::ai::oracle::build_context_pack(&parse_module(&new).unwrap());
    assert_eq!(pack.symbol_count, 3);

    let root = temp_folder();
    fs::write(root.join("m.ax"), &old).unwrap();
    let (_, impact) = axiom(&root, &["impact", "m.ax", "f", "--json"]);
    assert_eq!(impact["direct_callers"], json!(["g"]));
    assert_eq!(impact["repo_total_symbols"], 3);
}

#[test]
fn a_proof_of_a_method_has_the_hash_of_the_impls_of_its_type() {
    let source = "module m
struct A { x: u64 }
impl A { fn g(self) -> u64 { self.x } }
";
    let root = temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    let (code, report) = axiom(&root, &["check", "main.ax", "--json"]);
    assert_eq!(code, Some(0), "{report}");
    let symbols = report["symbols"].as_array().unwrap();
    let impls = symbols.iter().find(|s| s["name"] == "impl::A").unwrap();
    let hash = impls["hash"].as_str().unwrap();
    assert_eq!(
        report["tier1_verifications"][0]["symbol"],
        format!("m.A.g{hash}"),
        "{report}"
    );
}

#[test]
fn changing_a_string_that_looks_like_a_tuple_temporary_changes_the_precondition() {
    compare(&[(
        "the caller must now supply a different string",
        r#"fn f(x: str) -> str requires { x == "__tup_1" } { x }"#,
        r#"fn f(x: str) -> str requires { x == "__tup_2" } { x }"#,
        (&[("f", "REQUIRES_STRENGTHENED")], &[]),
    )]);
}

#[test]
fn a_report_restores_the_imported_function_name_and_keeps_the_quoted_text() {
    let lib = "module lib\nfn tag(x: str) -> str { x }\n";
    let old = "module main\nimport lib;\nfn f(x: str) -> str { x }\nfn main() -> u64 { 0 }\n";
    let new = old.replace(
        "str { x }",
        r#"str requires { tag(x) == "lib__tag" } { x }"#,
    );
    let versions = Versions::new(&two_files([lib, old]), &two_files([lib, &new]));
    let (code, report) = versions.audit("/main.ax", &[]);
    assert_eq!(code, Some(2), "{report}");
    assert_eq!(report["tier0_errors"], 0, "{report}");
    assert_eq!(found(&report), [json!(["f", "REQUIRES_STRENGTHENED"])]);
    let detail = report["axiom_violations"][0]["detail"].as_str().unwrap();
    assert!(detail.contains(r#"lib::tag(x) == "lib__tag""#), "{detail}");
}

#[test]
fn an_earlier_destructuring_does_not_change_a_helper_used_in_a_contract() {
    let old = "fn h(a: u64) -> u64 { let (x, y) = (a, 1); x }
               fn f(a: u64) -> u64 ensures |r| { r == h(a) } { a }";
    let new = format!("priv fn first() -> u64 {{ let (a, b) = (1, 2); a }}\n{old}");
    compare(&[(
        "only the generated tuple number shifts",
        old,
        &new,
        (&[], &[]),
    )]);
}
