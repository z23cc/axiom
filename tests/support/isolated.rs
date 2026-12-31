//! Tests that inspect process-wide counters must not share them with other tests.
use std::process::Command;

/// The parent runs this one test in a fresh process. Only the child executes the body.
pub fn in_parent(test: impl Fn()) -> bool {
    let full = std::any::type_name_of_val(&test);
    let (_, name) = full.split_once("::").unwrap();
    const CHILD: &str = "AXIOM_ISOLATED_TEST";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return false;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(CHILD, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name}: {stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
