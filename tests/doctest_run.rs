#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use std::{fs, process::Command};

fn doctest(docs: &str, exit: i32) -> (temp::TempPath, String, String) {
    let root = temp::temp_folder();
    let source = format!("module guide\n{docs}\nfn identity(x: u64) -> u64 {{ x }}\n");
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site", "--test"]);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{docs}\n{out}\n{err}");
    (root, out, err)
}

#[test]
fn hidden_setup_runs_but_only_axiom_fences_hide_lines() {
    let docs = r#"/// ```axiom
/// # let answer = identity(42);
/// #
/// assert_eq(answer, 42);
/// ```
/// ```text
/// # visible heading
/// ## visible subheading
/// assert(false);
/// ```"#;
    let (root, out, _) = doctest(docs, 0);
    assert!(out.contains("doc tests: 1 passed, 0 ignored"), "{out}");
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(!html.contains("let answer"), "{html}");
    assert!(html.contains("assert_eq(answer, 42);"), "{html}");
    assert!(
        html.contains("# visible heading\n## visible subheading\nassert(false);"),
        "{html}"
    );

    let (_, _, err) = doctest(&docs.replace("identity(42)", "identity(0)"), 1);
    assert!(
        err.contains("main.ax:5:5:") && err.contains("assert_eq failed"),
        "{err}"
    );
}

#[test]
fn no_run_checks_without_executing_and_ignore_skips_parsing() {
    let docs = r#"/// ```axiom,no_run
/// assert(false);
/// ```
/// ```axiom,ignore
/// ## literal hash
/// let = ;
/// ```"#;
    let (root, out, _) = doctest(docs, 0);
    assert!(out.contains("doc tests: 1 passed, 1 ignored"), "{out}");
    let html = fs::read_to_string(root.join("site/index.html")).unwrap();
    assert!(
        html.contains("# literal hash") && !html.contains("## literal hash"),
        "{html}"
    );
}

#[test]
fn no_run_and_should_panic_reject_type_errors() {
    for mode in ["no_run", "should_panic"] {
        let docs = format!("/// ```axiom,{mode}\n/// assert(42);\n/// ```");
        let (_, _, err) = doctest(&docs, 1);
        assert!(err.contains("assert expects bool"), "{mode}: {err}");
    }
}

#[test]
fn should_panic_matches_case_sensitive_substrings_of_runtime_errors() {
    let docs = "/// ```axiom,should_panic,expected=failed\n/// assert(false);\n/// ```";
    for example in [docs.to_owned(), docs.replace(",expected=failed", "")] {
        let (_, out, _) = doctest(&example, 0);
        assert!(out.contains("doc tests: 1 passed, 0 ignored"), "{out}");
    }

    let (_, _, err) = doctest(&docs.replace("failed", "Failed"), 1);
    assert!(err.contains("assertion failed"), "{err}");
}

#[test]
fn rechecking_while_condition_reports_the_condition_line_on_division_by_zero() {
    let docs = r#"/// ```axiom,run
/// let mut n = 1;
/// while 2 / n > 0 {
///     n = 0;
/// }
/// ```"#;
    let (_, _, err) = doctest(docs, 1);
    assert!(
        err.contains("main.ax:4:") && err.contains("div_by_zero"),
        "{err}"
    );
}

#[test]
fn should_panic_rejects_a_passing_example() {
    let docs = "/// ```axiom,should_panic\n/// assert(true);\n/// ```";
    let (_, _, err) = doctest(docs, 1);
    assert!(err.contains("main.ax:3"), "{err}");
}
