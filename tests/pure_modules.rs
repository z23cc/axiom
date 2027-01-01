use crate::engines;
use crate::support;

use axiom::check::{CheckResult, check_module};
use axiom::fmt::format_module;
use axiom::incremental::IncrementalDb;
use axiom::parser::parse_module;
use engines::{ENGINES, runs};

fn check(source: &str) -> CheckResult {
    check_module(&parse_module(source).unwrap())
}

fn assert_error(result: &CheckResult, code: &str, symbol: &str) {
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| { d.code == code && d.severity == "ERROR" && d.symbol == symbol }),
        "missing {code} on {symbol}: {result:?}"
    );
}

#[test]
fn formatting_preserves_purity_and_explicit_mutation_is_allowed() {
    let source = "module demo
        struct Buffer { values: Vec<u64> }
        impl Buffer {
            fn push(mut self, n: u64) { self.values.push(n); }
            fn twice(mut self, n: u64) { self.push(n); self.push(n); }
        }
        fn fill(mut b: Buffer) { let mut n = 20; n += 1; b.twice(n); }
        fn main() -> u64 { let mut b = new Buffer { values: [] }; fill(mut b); b.values.wrapping_sum() }";
    for prefix in ["", "pure "] {
        let source = format!("{prefix}{source}");
        let formatted = format_module(&parse_module(&source).unwrap());
        assert!(
            formatted.starts_with(&format!("{prefix}module demo")),
            "{formatted}"
        );
        runs(&formatted, ENGINES, "42");
    }
}

#[test]
fn only_pure_modules_forbid_declared_effects_and_externs() {
    let source = "module demo
        fn stamp() -> u64 uses { Clock } { Clock.monotonic_ns() }
        struct S { n: u64 }
        impl S { fn log(self) uses { Console } { Console.print(self.n); } }
        extern fn native_probe() -> u64 uses {};";
    let ordinary = check(source);
    assert!(!ordinary.has_errors(), "{ordinary:?}");
    let pure = check(&format!("pure {source}"));
    for name in ["stamp", "S.log", "native_probe"] {
        assert_error(&pure, "PURE_EFFECT_VIOLATION", name);
    }
}

#[test]
fn missing_effects_are_undeclared_in_every_module() {
    let source = "module demo
        table Entries { value: u64 }
        fn read(k: Key<Entries>) -> u64 { Entries[k].value }
        fn write(k: Key<Entries>) { Entries[k].value = 2; }
        fn args() -> u64 { Io.argc() }
        fn clock() -> u64 { Clock.monotonic_ns() }
        fn wait() { Task.join_all(); }";
    for prefix in ["", "pure "] {
        let result = check(&format!("{prefix}{source}"));
        for name in ["read", "write", "args", "clock", "wait"] {
            assert_error(&result, "UNDECLARED_EFFECT", name);
        }
        assert!(
            result
                .diagnostics
                .iter()
                .all(|d| d.severity != "ERROR" || d.code == "UNDECLARED_EFFECT"),
            "{result:?}"
        );
    }
}

#[test]
fn user_externs_require_ffi_even_with_an_empty_effect_list() {
    for uses in ["", "uses {}"] {
        let items = format!("module demo\nextern fn native_probe() -> u64 {uses};");
        let result = check(&format!("{items} fn call() {{ let x = native_probe(); }}"));
        assert_error(&result, "UNDECLARED_EFFECT", "call");
        assert!(
            result.diagnostics.iter().any(|d| d.message.contains("Ffi")),
            "{result:?}"
        );
        let declared = check(&format!(
            "{items} fn call() uses {{ Ffi }} {{ let x = native_probe(); }}"
        ));
        assert!(!declared.has_errors(), "{declared:?}");
    }
}

#[test]
fn trusted_standard_library_externs_can_have_no_effects() {
    // Gguf.new wraps the standard library's axiom_gguf_new() uses {}.
    let source = "module demo
        import std_gguf;
        fn main() -> u64 { let g = Gguf.new(); g.count() }";
    for prefix in ["", "pure "] {
        runs(&format!("{prefix}{source}"), ENGINES, "0");
    }
}

#[test]
fn pure_importers_can_use_ordinary_helpers_without_effects() {
    let helpers = "module helpers
        pub fn answer(mut v: Vec<u64>) { v.push(42); }
        pub fn timestamp() -> u64 uses { Clock } { Clock.monotonic_ns() }";
    let files = [("helpers.ax", helpers)];
    let source = "pure module demo
        import helpers;
        fn main() -> u64 { let mut v: Vec<u64> = []; helpers::answer(mut v); v[0] }";
    for args in ENGINES {
        let (out, _) = support::workspace(source, &files, args, 0);
        assert!(out.trim_end().ends_with("=> 42"), "{args:?}: {out}");
    }
    let source = "pure module demo\nimport helpers;\nfn main() -> u64 { helpers::timestamp() }";
    let (out, _) = support::workspace(source, &files, &["check"], 2);
    assert!(
        out.contains("[UNDECLARED_EFFECT]") && out.contains("main —"),
        "{out}"
    );
    assert!(!out.contains("[PURE_EFFECT_VIOLATION]"), "{out}");
}

#[test]
fn an_ordinary_importer_preserves_the_imported_modules_purity_requirement() {
    let root = "module demo\nimport helpers;\nfn main() -> u64 { 1 }";
    let helpers =
        "pure module helpers\npub fn timestamp() -> u64 uses { Clock } { Clock.monotonic_ns() }";
    let (out, _) = support::workspace(root, &[("helpers.ax", helpers)], &["check"], 2);
    assert!(
        out.contains("[PURE_EFFECT_VIOLATION]") && out.contains("timestamp"),
        "{out}"
    );
}

#[test]
fn incremental_checks_revisit_unchanged_functions_when_only_purity_changes() {
    let mut db = IncrementalDb::new();
    let source = "module demo\nfn main() -> u64 uses { Clock } { Clock.monotonic_ns() }";
    let ordinary = parse_module(source).unwrap();
    let initial = db.check_incremental(&ordinary);
    assert!(!initial.tier0.has_errors(), "{initial:?}");
    let pure = parse_module(&format!("pure {source}")).unwrap();
    let rejected = db.check_incremental(&pure);
    assert_error(&rejected.tier0, "PURE_EFFECT_VIOLATION", "main");
    assert!(rejected.verifications.is_empty(), "{rejected:?}");
    let restored = db.check_incremental(&ordinary);
    assert!(!restored.tier0.has_errors(), "{restored:?}");
}

#[test]
fn vector_writes_require_a_mutable_receiver_in_all_modules() {
    for prefix in ["", "pure "] {
        let source = format!("{prefix}module demo\nfn touch(v: Vec<u64>) {{ v.set(0, 41); }}");
        assert_error(&check(&source), "IMMUTABLE_MUTATION", "touch");
    }
}

#[test]
fn the_predicate_of_a_type_is_not_a_part_of_the_function_before_it() {
    let util = "module util
        pub fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
        pub fn count(x: u64) -> u64 { let mut v = [x]; grow(mut v) }";
    let app = "pure module app
        import util;
        fn clean(x: u64) -> u64 { x }
        type Q = u64 where util::count(self) > 0;
        fn main() -> u64 { clean(1) }";
    support::workspace(app, &[("util.ax", util)], &["check"], 0);
    let (out, _) = support::workspace(app, &[("util.ax", util)], &["run"], 0);
    assert!(out.trim_end().ends_with("=> 1"), "{out}");

    let result = check(
        "pure module app
        fn one(x: u64) -> u64 { 1 }
        type Q = u64 where Fs.read_text(\"/etc/hosts\").is_some();
        fn main() -> u64 { one(1) }",
    );
    let errors = result.diagnostics.iter().filter(|d| d.severity == "ERROR");
    let errors: Vec<_> = errors.map(|d| (&*d.code, &*d.symbol)).collect();
    assert_eq!(errors, [("CONTRACT_EFFECT", "Q")], "{result:?}");
}
