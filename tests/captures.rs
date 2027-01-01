//! Optional fixed-point report, including functions without an explicit arena.
use axiom::{
    check::{CaptureReport, FunctionCaptures, capture_report},
    parser::parse_module,
};

fn report(src: &str) -> CaptureReport {
    let m = parse_module(src).unwrap();
    capture_report(&m)
}

fn function<'a>(report: &'a CaptureReport, name: &str) -> &'a FunctionCaptures {
    report
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("{name} missing from {report:?}"))
}

#[test]
fn forwarded_callbacks_are_resolved_after_the_callee_and_keep_contexts() {
    let src = "module capture
        fn start() -> u64 { forward(tick) }
        fn forward(cb: fn(u64) -> u64) -> u64 { run(cb) }
        fn run(step: fn(u64) -> u64) -> u64 {
            let mut out = step(3);
            arena { out += step(4); }
            out
        }
        fn tick(x: u64) -> u64 uses { Clock } { x + Clock.unix_seconds() }
        fn unused(f: fn(u64) -> u64) -> u64 { 0 }
        fn noop() -> u64 { unused(tick) }";
    let r = report(src);
    assert!(r.limitations.is_empty(), "{r:?}");
    let forward = function(&r, "forward");
    assert_eq!(forward.callbacks.len(), 2);
    assert!(
        forward
            .callbacks
            .iter()
            .all(|c| c.parameter == "cb" && !c.in_task)
    );
    assert!(forward.callbacks.iter().any(|c| c.in_arena));
    assert!(forward.callbacks.iter().any(|c| !c.in_arena));
    let start = function(&r, "start");
    assert!(start.uses.is_empty());
    assert_eq!(start.named_callbacks.len(), 2);
    for cb in &start.named_callbacks {
        assert_eq!(cb.callee, "forward");
        assert_eq!(cb.callback, "tick");
        assert_eq!(cb.parameter, "cb");
        assert_eq!(cb.line, 2);
        assert_eq!(cb.uses, ["Clock"]);
    }
    assert!(function(&r, "noop").named_callbacks.is_empty());
    assert!(function(&r, "unused").callbacks.is_empty());
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        serde_json::to_value(report(src)).unwrap()
    );
}

#[test]
fn parameter_memory_flows_to_returns_shares_and_distinct_stores() {
    let r = report(
        "module capture
        fn identity(s: str) -> str { s }
        fn wrapper(s: str) -> str { identity(s) }
        fn scalar(s: str) -> u64 { s.len() }
        fn save(mut dst: Vec<str>, input: str) { dst.push(input); }
        fn relay(mut dst: Vec<str>, msg: str) { save(mut dst, msg); }
        table Entry { text: str }
        fn publish(s: str) uses { Entry } { Entry.insert(s); }
        fn send(c: Channel<str>, s: str) { c.send(s); }",
    );
    assert_eq!(function(&r, "wrapper").returned, ["s"]);
    assert!(function(&r, "scalar").returned.is_empty());
    assert_eq!(function(&r, "save").stored_in["dst"], ["input"]);
    assert_eq!(function(&r, "relay").stored_in["dst"], ["msg"]);
    assert_eq!(function(&r, "publish").shared, ["s"]);
    assert_eq!(function(&r, "send").shared, ["s"]);
    assert_eq!(function(&r, "publish").uses, ["Entry"]);
    assert!(function(&r, "identity").shared.is_empty());
}

#[test]
fn task_and_pipeline_callbacks_are_distinct_from_declarations() {
    let r = report(
        "module capture
        fn run(f: fn(u64) -> u64) -> u64 {
            let c = Channel<u64>.new();
            parallel { spawn { arena { c.send(f(4)); } } } c.recv()
        }
        fn higher(f: fn(u64) -> u64) -> u64 { run(f) }
        fn tick(x: u64) -> u64 uses { Clock } { x + Clock.unix_seconds() }
        fn client() -> u64 { higher(tick) }
        fn pipeline(v: Vec<u64>) -> u64 { v.map(tick).sum() }",
    );
    for name in ["run", "higher"] {
        let cb = &function(&r, name).callbacks[0];
        assert!(cb.in_task && cb.in_arena, "{r:?}");
    }
    let cb = &function(&r, "client").named_callbacks[0];
    assert!(cb.in_task && cb.in_arena);
    let cb = &function(&r, "pipeline").named_callbacks[0];
    assert_eq!(cb.callback, "tick");
    assert_eq!(cb.callee, "map");
    assert_eq!(cb.uses, ["Clock"]);
    assert!(!cb.in_task && !cb.in_arena);
}

#[test]
fn high_parameter_origins_are_conservative_and_do_not_alias_the_first_bit() {
    let args = (0..66)
        .map(|i| format!("s{i}: str"))
        .collect::<Vec<_>>()
        .join(", ");
    let r = report(&format!("module capture\nfn last({args}) -> str {{ s65 }}"));
    assert_eq!(function(&r, "last").returned, ["s63", "s64", "s65"]);
    assert!(r.limitations.iter().any(|msg| msg.contains("64")));
}

#[test]
fn analyze_concrete_generic_calls_but_do_not_guess_unused_types() {
    let r = report(
        "module capture
        fn id<T>(v: T) -> T { v }
        fn invoke(text: str) -> str { id(text) }
        fn count(x: u64) -> u64 { id(x) }",
    );
    assert_eq!(function(&r, "invoke").returned, ["text"]);
    assert!(function(&r, "count").returned.is_empty());
    assert!(r.limitations.iter().any(|msg| msg.contains("generic")));
}

#[test]
fn recursive_types_stop_analysis_and_arena_errors_remain_visible() {
    for declarations in [
        "type A = B; type B = A;",
        "struct Box<T> { v: T, w: Vec<Box<Box<T>>> }",
    ] {
        let r = report(&format!(
            "module capture\n{declarations}\nfn main() -> u64 {{ 1 }}"
        ));
        assert!(r.functions.is_empty());
        assert!(!r.limitations.is_empty());
    }
    let source = "module capture
        fn invalid() -> str { let mut s = \"\"; arena { s = f\"{1}\"; } s }";
    let m = parse_module(source).unwrap();
    let r = capture_report(&m);
    assert!(r.limitations.iter().any(|msg| msg.contains("Arena escape")));
    assert!(
        axiom::check::check_module(&m)
            .diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION")
    );
}
