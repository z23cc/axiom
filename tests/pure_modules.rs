mod support;

use axiom::check::{check_module, CheckResult};
use axiom::fmt::format_module;
use axiom::incremental::IncrementalDb;
use axiom::parser::parse_module;

fn check(source: &str) -> CheckResult {
    check_module(&parse_module(source).unwrap())
}

fn assert_violation(result: &CheckResult, symbol: &str) {
    assert!(
        result.diagnostics.iter().any(|d| {
            d.code == "PURE_EFFECT_VIOLATION" && d.severity == "ERROR" && d.symbol == symbol
        }),
        "missing purity error on {symbol}: {result:?}"
    );
}

const VALUES: &str = "module demo
    struct Pair { left: u64, right: u64 }
    fn build(x: u64) -> Pair {
        let mut n = x;
        n += 1;
        let mut v = Vec.new();
        v.push(n);
        Pair { left: n, right: v.len() }
    }
    fn main() -> u64 { let p = build(41); p.left }";

#[test]
fn formatting_preserves_purity_and_local_mutation_is_allowed() {
    for prefix in ["", "pure "] {
        let source = format!("{prefix}{VALUES}");
        let formatted = format_module(&parse_module(&source).unwrap());
        assert!(
            formatted.starts_with(&format!("{prefix}module demo")),
            "{formatted}"
        );
        let result = check(&formatted);
        assert!(!result.has_errors(), "{formatted}\n{result:?}");
    }
}

const EFFECTS: &str = "module demo
    fn declared() -> u64 uses { Console } { 1 }
    fn clock() -> u64 { Time.now_ns() }
    fn start() { spawn { let x = 1; } }
    fn wait() { Task.join_all(); }
    fn overwrite(mut x: u64) { x = 7; }
    fn append(mut values: Vec) { values.push(7); }
    fn invoke(cb: fn(u64) -> u64) -> u64 { cb(1) }
    fn log_value(x: u64) -> u64 uses { Console } { Console.print(x); x }
    fn indirect() -> u64 { invoke(log_value) }";

#[test]
fn ordinary_modules_keep_their_existing_effect_rules() {
    let result = check(EFFECTS);
    assert!(!result.has_errors(), "{result:?}");
}

#[test]
fn purity_checks_each_caller_even_when_its_effect_list_is_empty() {
    let result = check(&format!("pure {EFFECTS}"));
    for name in [
        "declared",
        "clock",
        "start",
        "wait",
        "overwrite",
        "append",
        "indirect",
    ] {
        assert_violation(&result, name);
    }
}

#[test]
fn omitted_capabilities_do_not_hide_table_io_ffi_or_implicit_drop_effects() {
    let source = "module demo
        table Entries { value: u64 }
        fn read(k: Key<Entries>) -> u64 { Entries[k].value }
        fn write(k: Key<Entries>) { Entries[k].value = 2; }
        fn args() -> u64 { Io.argc() }
        extern fn native_probe() -> u64 uses {};
        fn foreign() { let result = native_probe(); }
        struct Guard { id: u64 }
        impl Drop for Guard {
            fn drop(self) uses { Console } { Console.print(self.id); }
        }
        fn release() { let g = Guard { id: 3 }; }";
    let ordinary = check(source);
    let names = ["read", "write", "args", "foreign", "release"];
    for name in names {
        assert!(
            ordinary
                .diagnostics
                .iter()
                .any(|d| d.code == "UNDECLARED_EFFECT" && d.symbol == name),
            "{ordinary:?}"
        );
    }
    let pure = check(&format!("pure {source}"));
    for name in names {
        assert_violation(&pure, name);
    }
}

#[test]
fn trusted_externs_with_empty_effect_lists_are_still_external_calls() {
    // Gguf.new wraps the standard library's trusted axiom_gguf_new() uses {}.
    let source = "module demo
        import std_gguf;
        fn main() -> u64 { let g = Gguf.new(); g.count() }";
    support::cli(source, &["check"], 0);
    let (out, err) = support::cli(&format!("pure {source}"), &["check"], 2);
    assert!(
        format!("{out}{err}").contains("[PURE_EFFECT_VIOLATION]"),
        "{out}{err}"
    );
}

#[test]
fn imported_helpers_are_checked_for_effects_at_the_pure_call_site() {
    let helpers = "module helpers
        pub fn answer() -> u64 { 42 }
        pub fn timestamp() -> u64 { Time.now_ns() }";
    let files = [("helpers.ax", helpers)];
    let root = "module demo\nimport helpers;\nfn main() -> u64 { helpers::timestamp() }";
    support::workspace(root, &files, &["check"], 0);
    let pure = format!("pure {root}");
    support::workspace(&pure.replace("timestamp", "answer"), &files, &["check"], 0);
    let (out, err) = support::workspace(&pure, &files, &["check"], 2);
    assert!(
        format!("{out}{err}").contains("[PURE_EFFECT_VIOLATION]"),
        "{out}{err}"
    );
}

#[test]
fn incremental_checks_revisit_unchanged_functions_when_only_purity_changes() {
    let mut db = IncrementalDb::new();
    let source = "module demo\nfn main() -> u64 { Time.now_ns() }";
    let ordinary = parse_module(source).unwrap();
    let initial = db.check_incremental(&ordinary);
    assert!(!initial.tier0.has_errors(), "{initial:?}");
    let pure = parse_module(&format!("pure {source}")).unwrap();
    let rejected = db.check_incremental(&pure);
    assert_violation(&rejected.tier0, "main");
    assert!(rejected.verifications.is_empty(), "{rejected:?}");
    let restored = db.check_incremental(&ordinary);
    assert!(!restored.tier0.has_errors(), "{restored:?}");
}

#[test]
fn mutable_locals_can_alias_borrowed_vectors_by_binding_or_assignment() {
    let source = "module demo
        fn bound(v: Vec) { let mut x = v; x.push(3); }
        fn assigned(v: Vec) { let mut x = Vec.new(); x = v; x.push(3); }";
    let ordinary = check(source);
    assert!(!ordinary.has_errors(), "{ordinary:?}");
    let pure = check(&format!("pure {source}"));
    assert_violation(&pure, "bound");
    assert_violation(&pure, "assigned");
}

const BUFFERS: &str = "pure module buffers
    pub struct Buffer { values: Vec, count: u64 }
    impl Buffer {
        pub fn push(mut self, x: u64) {
            self.values.push(x);
            self.count = self.count + 1;
        }
        pub fn record(mut self, offset: u64, source: Vec) {
            self.push(offset + source.len());
        }
    }";

#[test]
fn pure_mut_self_accepts_an_owned_local_and_reborrows_self() {
    let source = "module demo
        import buffers;
        fn main() -> u64 {
            let mut buf = Buffer { values: Vec.new(), count: 0 };
            let other = Vec.new();
            buf.record(7, other);
            buf.count
        }";
    for prefix in ["", "pure "] {
        support::workspace(
            &format!("{prefix}{source}"),
            &[("buffers.ax", BUFFERS)],
            &["check"],
            0,
        );
    }
}

#[test]
fn pure_mut_self_requires_exclusive_access_even_in_ordinary_callers() {
    let cases = [
        "fn write(mut buf: Buffer) { buf.push(1); }",
        "fn write(mut outer: Outer) { outer.buf.push(1); }",
        "fn write(input: Buffer) { let mut buf = input; buf.push(1); }",
        "fn write(input: Outer) { let mut buf = input.buf; buf.push(1); }",
        "fn write() {
            let mut buf = Buffer { values: Vec.new(), count: 0 };
            buf.record(7, buf.values);
        }",
    ];
    for prefix in ["", "pure "] {
        for case in cases {
            let source = format!(
                "{prefix}module demo
                 import buffers;
                 struct Outer {{ buf: Buffer }}
                 {case}
                 fn main() -> u64 {{ 0 }}"
            );
            let (out, err) = support::workspace(&source, &[("buffers.ax", BUFFERS)], &["check"], 2);
            let report = format!("{out}{err}");
            assert!(
                report.contains("[PURE_EFFECT_VIOLATION]")
                    || report.contains("[MVS_ALIASING_VIOLATION]"),
                "{source}\n{report}"
            );
        }
    }
}

#[test]
fn pure_mut_self_does_not_authorize_writes_to_other_parameters() {
    let result = check(
        "pure module demo
         struct Counter { count: u64 }
         impl Counter {
             fn update(mut self, delta: u64, mut other: Counter) {
                 self.count = self.count + delta;
                 other.count = self.count;
             }
             fn append(mut self, input: Vec) {
                 let mut alias = input;
                 alias.push(self.count);
             }
             fn nested(mut self, foreign: Vec<Vec<u64>>) {
                 foreign.get(0).push(7);
             }
         }",
    );
    assert_violation(&result, "Counter.update");
    assert_violation(&result, "Counter.append");
    assert_violation(&result, "Counter.nested");
}

#[test]
fn pure_callers_reject_ordinary_helpers_with_mut_parameters() {
    let helpers = "module helpers
        pub fn bump(mut x: u64) { x = x + 1; }";
    let files = [("helpers.ax", helpers)];
    let source = "module demo
        import helpers;
        fn main() -> u64 {
            let mut n: u64 = 0;
            helpers::bump(mut n);
            n
        }";
    support::workspace(source, &files, &["check"], 0);
    let (out, err) = support::workspace(&format!("pure {source}"), &files, &["check"], 2);
    assert!(
        format!("{out}{err}").contains("[PURE_EFFECT_VIOLATION]"),
        "{out}{err}"
    );
}

#[test]
fn pure_mut_self_propagates_helper_and_drop_effects_to_callers() {
    let result = check(
        "pure module demo
         struct Guard { id: u64 }
         impl Drop for Guard {
             fn drop(self) uses {} { let stamp = Time.now_ns(); }
         }
         fn sample() -> u64 { Time.now_ns() }
         struct Counter { count: u64 }
         impl Counter {
             fn refresh(mut self) { self.count = sample(); }
             fn release(mut self) { let g = Guard { id: self.count }; }
         }
         fn read() { let mut c = Counter { count: 0 }; c.refresh(); }
         fn clear() { let mut c = Counter { count: 0 }; c.release(); }",
    );
    for (caller, method, effect) in [
        ("read", "Counter.refresh", "sample"),
        ("clear", "Counter.release", "Guard.drop"),
    ] {
        assert_violation(&result, method);
        assert!(
            result.diagnostics.iter().any(|d| {
                d.code == "PURE_EFFECT_VIOLATION"
                    && d.symbol == caller
                    && [method, effect, "Time"]
                        .iter()
                        .all(|s| d.message.contains(s))
            }),
            "{result:?}"
        );
    }
}

#[test]
fn checked_and_unchecked_vector_writes_require_a_mutable_receiver_in_all_modules() {
    for prefix in ["", "pure "] {
        for method in ["set", "set_unchecked"] {
            let source = format!("{prefix}module demo\nfn touch(v: Vec) {{ v.{method}(0, 41); }}");
            let result = check(&source);
            assert!(
                result.diagnostics.iter().any(|d| {
                    d.code == "IMMUTABLE_MUTATION" && d.severity == "ERROR" && d.symbol == "touch"
                }),
                "{source}\n{result:?}"
            );
        }
    }
}

#[test]
fn a_local_function_value_can_call_a_pure_function() {
    let result = check(
        "pure module demo
         fn increment(x: u64) -> u64 { x +% 1 }
         fn main() -> u64 { let step = |x| increment(x); step(41) }",
    );
    assert!(!result.has_errors(), "{result:?}");
}

#[test]
fn a_local_binding_runs_the_imported_drop_body_even_with_empty_uses() {
    let guards = "module guards
        pub struct Guard { id: u64 }
        impl Drop for Guard {
            fn drop(self) uses {} { let stamp = Time.now_ns(); }
        }";
    let files = [("guards.ax", guards)];
    let source = "module demo
        import guards;
        fn main() -> u64 { let g = Guard { id: 3 }; g.id }";
    support::workspace(source, &files, &["check"], 0);
    let (out, err) = support::workspace(&format!("pure {source}"), &files, &["check"], 2);
    assert!(
        format!("{out}{err}").contains("[PURE_EFFECT_VIOLATION]"),
        "{out}{err}"
    );
}

#[test]
fn an_ordinary_importer_preserves_the_imported_modules_purity_requirement() {
    let root = "module demo\nimport helpers;\nfn main() -> u64 { helpers::timestamp() }";
    let helpers = "pure module helpers\npub fn timestamp() -> u64 { Time.now_ns() }";
    let (out, err) = support::workspace(root, &[("helpers.ax", helpers)], &["check"], 2);
    let report = format!("{out}{err}");
    assert!(
        report.contains("[PURE_EFFECT_VIOLATION]") && report.contains("timestamp"),
        "{report}"
    );
}

#[test]
fn a_recursive_call_chain_reports_the_path_to_the_declared_effect() {
    let result = check(
        "pure module demo
         fn entry() -> u64 { ping(3) }
         fn ping(n: u64) -> u64 { if n == 0 { 0 } else { pong(n - 1) } }
         fn pong(n: u64) -> u64 { if n == 0 { sample() } else { ping(n - 1) } }
         fn sample() -> u64 uses { Clock } { Clock.now() }",
    );
    assert_violation(&result, "entry");
    assert!(
        result.diagnostics.iter().any(|d| {
            d.code == "PURE_EFFECT_VIOLATION"
                && d.symbol == "entry"
                && ["ping", "pong", "sample", "Clock"]
                    .iter()
                    .all(|part| d.message.contains(part))
        }),
        "{result:?}"
    );
}

#[test]
fn option_map_accepts_inline_and_named_pure_callbacks() {
    for callback in ["|n| n + 1", "increment"] {
        let source = format!(
            "pure module demo
             fn increment(n: u64) -> u64 {{ n + 1 }}
             fn mapped() -> Option<u64> {{
                 let input = Option<u64>.Some {{ value: 41 }};
                 input.map({callback})
             }}"
        );
        support::cli(&source, &["check"], 0);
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
        type Q = u64 where Str.len(Fs.read_text(\"/etc/hosts\")) > 0;
        fn main() -> u64 { one(1) }",
    );
    let errors = result.diagnostics.iter().filter(|d| d.severity == "ERROR");
    let errors: Vec<_> = errors.map(|d| (&*d.code, &*d.symbol)).collect();
    assert_eq!(errors, [("CONTRACT_EFFECT", "Q")], "{result:?}");
}

#[test]
fn option_map_rejects_effectful_and_unknown_callbacks() {
    for (params, callback) in [("", "|n| Time.now_ns()"), ("step: fn(u64) -> u64", "step")] {
        let source = format!(
            "module demo
             fn mapped({params}) -> Option<u64> {{
                 let input = Option<u64>.Some {{ value: 41 }};
                 input.map({callback})
             }}"
        );
        support::cli(&source, &["check"], 0);
        let (out, err) = support::cli(&format!("pure {source}"), &["check"], 2);
        assert!(
            format!("{out}{err}").contains("[PURE_EFFECT_VIOLATION]"),
            "{source}\n{out}{err}"
        );
    }
}
