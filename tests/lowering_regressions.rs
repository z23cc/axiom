use std::fs;
use std::process::Command;

const JSON_LOCAL: &str = r#"module lifetime
fn user() -> str {
 let doc = Json.parse("{\"user\":\"alice_chen\"}");
 sanitize(doc.get_str("user"))
}
fn main() -> u64 {
 let doc = Json.parse("{\"user\":\"alice_chen\"}"); let x = sanitize(doc.get_str("user"));
 if Str.eq(x, "alice_chen") { 42 } else { 7 }
}
"#;

const JSON_RETURNED: &str = r#"module lifetime
fn user() -> str {
 let doc = Json.parse("{\"user\":\"alice_chen\"}");
 sanitize(doc.get_str("user"))
}
fn main() -> u64 {
 let x = user();
 if Str.eq(x, "alice_chen") { 42 } else { 7 }
}
"#;

const SHADOW: &str = r#"module trial fn main() -> u64 { let x = 7; let x = if x > 0 { x + 1 } else { x + 2 }; x }
"#;

const IF_BLOCK: &str = r#"module example
struct Guard { id: u64 }
impl Drop for Guard { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn main() -> u64 uses { Console } {
 let res = if true { let buf = Guard { id: 7 }; buf.id } else { 8 }; res }
"#;

const ONLY_PRE: &str = r#"module demo
fn identity(x: u64) -> u64 requires { x > 0 } { x }
fn main() -> u64 ensures |r| { r >= 0 } { identity(42) }
"#;

fn cli(name: &str, source: &str, args: &[&str]) -> String {
    let dir = std::env::temp_dir().join(format!("axiom-lowering-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("main.ax"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&dir)
        .args(args)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{name} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn check_result(output: &str, suffix: &str, drops: &[&str]) {
    assert!(output.trim_end().ends_with(suffix), "{output}");
    let events: Vec<_> = output.lines().filter(|s| s.starts_with("drop ")).collect();
    assert_eq!(events, drops, "{output}");
}

macro_rules! backend_tests {
    ($name:ident, $source:ident, $value:literal, $drops:expr) => {
        mod $name {
            use super::*;

            #[test]
            fn interpreter() {
                let out = cli(
                    concat!(stringify!($name), "-interp"),
                    $source,
                    &["run", "main.ax"],
                );
                check_result(&out, concat!("=> ", $value), $drops);
            }

            #[test]
            #[cfg(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "linux", target_arch = "x86_64")
            ))]
            fn jit() {
                let out = cli(
                    concat!(stringify!($name), "-jit"),
                    $source,
                    &["run", "main.ax", "--jit"],
                );
                assert!(out.contains("JIT"), "{out}");
                check_result(&out, concat!("=> ", $value), $drops);
            }

            #[test]
            fn llvm() {
                let out = cli(
                    concat!(stringify!($name), "-llvm"),
                    $source,
                    &[
                        "build",
                        "main.ax",
                        "--target",
                        "native",
                        "-o",
                        "./program",
                        "--run",
                    ],
                );
                check_result(&out, concat!("[Axiom Native] ", $value), $drops);
            }
        }
    };
}

backend_tests!(json_string_after_last_doc_use, JSON_LOCAL, 42, &[]);
backend_tests!(json_string_returned_from_function, JSON_RETURNED, 42, &[]);
backend_tests!(shadow_initializer_reads_outer_binding, SHADOW, 8, &[]);
backend_tests!(if_expression_drops_guard_once, IF_BLOCK, 7, &["drop 7"]);
backend_tests!(requires_only_callee, ONLY_PRE, 42, &[]);

#[test]
fn requires_only_callee_is_unchecked_and_caller_proves_both_obligations() {
    let report = cli("verify", ONLY_PRE, &["check", "main.ax"]);
    assert!(
        report
            .lines()
            .any(|line| line.contains("identity#") && line.contains("Unchecked")),
        "{report}"
    );
    assert!(
        report.lines().any(|line| line.contains("main#")
            && line.contains("Proven")
            && line.contains("(2/2 obligations proven)")),
        "{report}"
    );
}

const DROP_BRANCHES: &str = r#"module branch_owners
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("drop", self.id); }
}
fn sink(take g: Guard) -> u64 uses { Console } { g.id }
fn maybe(c: bool) -> u64 uses { Console } {
    let g = Guard { id: 600 };
    if c { let z = sink(take g); return z; }
    g.id
}
fn choose(c: bool) -> Guard uses { Console } {
    let a = Guard { id: 310 };
    let b = Guard { id: 311 };
    if c { a } else { b }
}
fn main() -> u64 uses { Console } {
    let x = maybe(true);
    let y = maybe(false);
    let a = choose(true);
    let b = choose(false);
    x + y + a.id + b.id
}
"#;

backend_tests!(
    drop_on_the_selected_path,
    DROP_BRANCHES,
    1821,
    &["drop 600", "drop 600", "drop 311", "drop 310", "drop 311", "drop 310"]
);

#[test]
fn reject_unsupported_drop_escapes_before_codegen() {
    for (i, (body, code)) in [
        ("struct Holder { g: Guard, n: u64 }", "DROP_FIELD"),
        (
            "fn leak(c: bool) -> u64 uses { Console } {
             let g = Guard { id: 7 };
             if c { let v = sink(take g); }
             0
         }",
            "DROP_CONDITIONAL_MOVE",
        ),
        (
            "fn leak(c: bool) -> u64 uses { Console } {
             let g = Guard { id: 7 };
             let z = if c { sink(take g) } else { g.id };
             z
         }",
            "DROP_CONDITIONAL_MOVE",
        ),
        (
            "fn leak(c: bool, g: Guard) -> Guard uses { Console } {
             let a = Guard { id: 7 };
             if c { a } else { g }
         }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
    ]
    .iter()
    .enumerate()
    {
        let m = axiom::parser::parse_module(&format!("{DROP_BRANCHES}\n{body}")).unwrap();
        let report = axiom::check::check_module(&m);
        assert!(
            report.diagnostics.iter().any(|d| &d.code == code),
            "case {i}: {report:?}"
        );
    }
}
