#[path = "support/engines.rs"]
mod engines;
mod support;

// Return 42 on success. Smaller codes identify the failed assertion on every backend.
const SOURCE: &str = r#"pure module json_value_checks
import std_json_value;

fn check_builder() -> u64 {
    if !Str.eq(json_finish(json_builder()), "{}") { return 1; }
    let key = "a\"b\\c";
    let text = "line\n\"quoted\"\\end\t";
    let b: JsonBuilder = json_add_str(json_builder(), key, text);
    let counts = json_add_u64(b, "count", 18446744073709551615);
    let flags = json_add_bool(counts, "on", true);
    let doc: JsonValue = json_value(json_finish(json_add_bool(flags, "off", false)));
    if !json_valid(doc) { return 2; }
    let name = json_field(doc, key);
    if !json_is_str(name) || !Str.eq(json_as_str(name), text) { return 3; }
    let count = json_field(doc, "count");
    if !json_is_u64(count) || json_as_u64(count) != 18446744073709551615 { return 4; }
    let enabled = json_field(doc, "on");
    if !json_is_bool(enabled) || !json_as_bool(enabled) { return 5; }
    let disabled = json_field(doc, "off");
    if !json_is_bool(disabled) || json_as_bool(disabled) { return 6; }

    let mut fluent = JsonBuilder.new();
    if !Str.eq(fluent.finish(), "{}") { return 7; }
    fluent.add_str(key, text);
    fluent.add_u64("count", U64.MAX);
    fluent.add_bool("on", true);
    fluent.add_bool("off", false);
    if !Str.eq(fluent.finish(), json_finish(json_add_bool(flags, "off", false))) { return 8; }
    0
}

fn check_navigation() -> u64 {
    let doc = json_value(" {\"other\":{\"rows\":9},\"rows\":[[1,2], [{\"a\\\"b\":\"x\\ny\"},0,null]]} ");
    let rows = json_field(doc, "rows");
    let row = json_at(rows, 1);
    let text = json_field(json_at(row, 0), "a\"b");
    if !Str.eq(json_as_str(text), "x\ny") { return 10; }
    let zero = json_at(row, 1);
    if !json_valid(zero) || !json_is_u64(zero) || json_as_u64(zero) != 0 { return 11; }
    let nil = json_at(row, 2);
    if !json_valid(nil) || json_is_u64(nil) || json_is_bool(nil) || json_is_str(nil) { return 12; }
    if json_valid(json_at(row, 3)) || json_valid(json_at(rows, 2)) { return 13; }
    if json_valid(json_field(doc, "missing")) || json_valid(json_field(doc, "a\"b")) { return 14; }
    if json_valid(json_at(doc, 0)) || json_valid(json_field(rows, "rows")) { return 15; }
    if json_valid(json_at(json_field(doc, "missing"), 0)) { return 16; }
    0
}

fn check_types() -> u64 {
    let digits = json_value("\"123\"");
    if !json_is_str(digits) || json_is_u64(digits) || json_as_u64(digits) != 0 { return 20; }
    let truth = json_value("\"true\"");
    if json_is_bool(truth) || json_as_bool(truth) { return 21; }
    let n = json_value("7");
    if json_is_str(n) || !Str.eq(json_as_str(n), "") || json_as_bool(n) { return 22; }
    let bad = json_value("{\"ok\":1} trailing");
    if json_valid(bad) || json_valid(json_field(bad, "ok")) { return 23; }
    if json_valid(json_value("")) || json_valid(json_value("[1,]")) { return 24; }
    if json_valid(json_value("{\"x\":[1}")) || json_valid(json_value("\"\\q\"")) { return 25; }
    0
}

fn non_u64(s: str) -> bool {
    let v = json_value(s);
    json_valid(v) && !json_is_u64(v) && json_as_u64(v) == 0
}

fn check_numbers() -> u64 {
    if !non_u64("-1") || !non_u64("-0") { return 30; }
    if !non_u64("1.0") || !non_u64("2e3") || !non_u64("1E-2") { return 31; }
    if !non_u64("18446744073709551616") || !non_u64("18446744073709551619") { return 32; }
    if json_valid(json_value("01")) || json_valid(json_value("+1")) { return 33; }
    if json_valid(json_value("1.")) || json_valid(json_value("1e+")) { return 34; }
    let max = json_value(" 18446744073709551615\n");
    if !json_is_u64(max) || json_as_u64(max) != 18446744073709551615 { return 35; }
    0
}

fn main() -> u64 {
    let builder = check_builder();
    if builder != 0 { return builder; }
    let navigation = check_navigation();
    if navigation != 0 { return navigation; }
    let types = check_types();
    if types != 0 { return types; }
    let numbers = check_numbers();
    if numbers != 0 { return numbers; }
    42
}
"#;

#[test]
fn pure_caller() {
    support::cli(SOURCE, &["check"], 0);
}

#[test]
fn interpreter() {
    use axiom::runtime::{Interpreter, Value};

    let dir = std::env::temp_dir().join(format!("ax-json-interp-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("main.ax");
    std::fs::write(&path, SOURCE).unwrap();
    let workspace = axiom::workspace::load_workspace(&path).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let mut vm = Interpreter::new(&workspace.merged, 1);
    // The combined suite rescans the same nested documents for many assertions.
    vm.world.max_steps = 250_000;
    assert_eq!(vm.call_fn("main", &mut []).unwrap(), Value::U64(42));
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit() {
    let (out, _) = support::cli(SOURCE, &["run", "--jit"], 0);
    assert!(
        out.contains("JIT") && out.trim_end().ends_with("=> 42"),
        "{out}"
    );
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(SOURCE, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
}

#[test]
fn node_wasm() {
    runs_on_wasm("checks", SOURCE);
}

fn runs_on_wasm(name: &str, source: &str) {
    let target = std::env::temp_dir().join(format!("ax-json-{name}-{}.wasm", std::process::id()));
    support::cli(
        source,
        &["build", "--target", "wasm", "-o", target.to_str().unwrap()],
        0,
    );
    let result = std::process::Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const env = { rpc_call() {}, clock_now() {}, console_i64() {} };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), {env});
            const code = require('node:vm').runInNewContext(
                'instance.exports.main()', {instance}, {timeout: 5000}
            );
            require('node:assert/strict').equal(code, 42n);
        "#,
        ])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_string_decodes_every_escape_that_a_str_can_hold() {
    // The first and the last scalar value of each UTF-8 length, and those around the surrogates.
    let edges = "\u{1}\u{7f}\u{80}\u{7ff}\u{800}\u{d7ff}\u{e000}\u{ffff}\u{10000}\u{10ffff}";
    let source = r#"module json_strings
        import std_json_value;
        fn text(raw: str, expected: str) -> bool {
            let v = json_value(raw);
            json_is_str(v) && Str.eq(json_as_str(v), expected)
        }
        fn no_text(raw: str) -> bool {
            let v = json_value(raw);
            json_valid(v) && !json_is_str(v) && Str.len(json_as_str(v)) == 0
        }
        fn main() -> u64 {
            if !text("\"\\u0001\\u007f\\u0080\\u07ff\\u0800\\uD7FF\\ue000\\uFFFF\\uD800\\uDC00\\udbff\\udfff\"", "EDGES") { return 1; }
            if !text("\"<\\b\\f>\"", "<BACKSPACEFORMFEED>") || !text("\"\"", "") { return 2; }
            if !text("\"é\\u4e2d\\n中\"", "é中\n中") { return 3; }
            if !no_text("\"\\u0000\"") || !no_text("\"\\uD800\"") || !no_text("\"\\uDC00\"") { return 4; }
            if !no_text("\"\\uD800\\uD800\"") || !no_text("\"\\uD800x\\uDC00\"") || !no_text("\"\\uDBFF\\n\"") { return 5; }
            let doc = json_value("{\"\\uD800\":1,\"\\u00e9\\b\":7}");
            if json_as_u64(json_field(doc, "éBACKSPACE")) != 7 || json_valid(json_field(doc, "")) { return 6; }
            42
        }"#
    .replace("EDGES", edges)
    .replace("BACKSPACE", "\x08")
    .replace("FORMFEED", "\x0c");
    engines::runs(&source, engines::ALL, "42");
    runs_on_wasm("strings", &source);
}
