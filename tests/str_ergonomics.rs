mod support;

use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault, Value};

const SOURCE: &str = r#"pure module string_checks
type Name = str;
struct Label { text: str }

fn join(prefix: str) -> Name { Str.concat(prefix, "iom") }

fn main() -> u64 {
    if !("abc" == "abc") || "abc" != "abc" { return 1; }
    if "abc" == "abd" || !("abc" != "abd") { return 2; }
    if !("" == "") || "" != "" || "" == "a" || !("a" != "") { return 3; }
    let escaped = "a\n\"\\";
    if escaped != Str.concat("a\n", "\"\\") || escaped == "a\\n\"\\" { return 4; }

    // Equal contents built with different splits must compare equal across allocations.
    let s: Name = join("ax");
    let other = Str.concat("axi", "om");
    if !(s == other) || s != other || s != "axiom" { return 5; }
    if s == Str.concat("ax", "ion") || !(s != "ax") { return 6; }
    if s.len() != 5 || escaped.len() != 4 || "".len() != 0 || "ax".len() != 2 { return 7; }
    let label = Label { text: other };
    if label.text.len() != 5 || label.text != join("ax") { return 8; }
    if join("a").len() != 4 || Str.concat(label.text, "!").len() != 6 { return 9; }
    42
}
"#;

#[test]
fn pure_module() {
    support::cli(SOURCE, &["check"], 0);
}

#[test]
fn interpreter() {
    let module = parse_module(SOURCE).unwrap();
    let mut vm = Interpreter::new(&module, 1);
    assert_eq!(vm.call_fn("main", &mut []).unwrap(), Value::U64(42));
}

#[test]
fn string_contracts() {
    let source = r#"pure module string_contracts
fn checked(s: str) -> str
    requires { s != "", s.len() == 2 }
    ensures |r| { r.len() == 3, r == "ax!" }
{ Str.concat(s, "!") }
"#;
    // String contracts are checked at runtime when SMT cannot translate them.
    let report = axiom::acp::analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let module = parse_module(source).unwrap();
    let check =
        |s: &str| Interpreter::new(&module, 1).call_fn("checked", &mut [Value::Str(s.into())]);
    assert_eq!(check("ax").unwrap(), Value::Str("ax!".into()));
    assert!(matches!(check("a"), Err(RuntimeFault::RequiresViolated(_))));
    assert!(matches!(check("ab"), Err(RuntimeFault::EnsuresViolated(_))));
}

#[test]
fn invalid_string_operations() {
    for (expr, code, message) in [
        (
            "s.len(1)",
            "ARG_COUNT_MISMATCH",
            "str.len expects 0 arguments",
        ),
        (
            "s.missing()",
            "UNKNOWN_METHOD",
            "str has no method 'missing'",
        ),
        (
            "s == 1",
            "TYPE_MISMATCH",
            "string comparison requires two strings",
        ),
        (
            "1 != s",
            "TYPE_MISMATCH",
            "string comparison requires two strings",
        ),
    ] {
        let source = format!("module invalid\nfn f(s: str) -> u64 {{ let x = {expr}; 0 }}");
        let (out, _) = support::cli(&source, &["check"], 2);
        assert!(
            out.contains(&format!("[{code}]")) && out.contains(message),
            "{expr}: {out}"
        );
    }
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
    let target =
        std::env::temp_dir().join(format!("ax-str-ergonomics-{}.wasm", std::process::id()));
    support::cli(
        SOURCE,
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
