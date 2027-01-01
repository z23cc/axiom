pub mod process;

use std::fs;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn cli(source: &str, args: &[&str], exit: i32) -> (String, String) {
    workspace(source, &[], args, exit)
}

pub fn workspace(
    source: &str,
    files: &[(&str, &str)],
    args: &[&str],
    exit: i32,
) -> (String, String) {
    let (status, out, err) = outcome(source, files, args);
    assert_eq!(
        status.code(),
        Some(exit),
        "{args:?}: {source}\n{status}\nstdout: {out}\nstderr: {err}"
    );
    (out, err)
}

/// How `axiom` ends, its stdout and its stderr.
pub fn outcome(
    source: &str,
    files: &[(&str, &str)],
    args: &[&str],
) -> (ExitStatus, String, String) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("axiom-cli-{}-{id}", std::process::id()));
    fs::create_dir(&root).unwrap();
    write_files(&root, files);
    write_files(&root, &[("main.ax", source)]);

    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args([args[0], "main.ax"]).args(&args[1..]);
    let (status, out, err) = process::run(command, &root);
    fs::remove_dir_all(root).unwrap();
    (status, out, err)
}

/// `program` with `to` for `from`, which it must have: a test of a changed program says nothing if
/// there is no change.
#[allow(dead_code)] // Not every test target changes a program.
pub fn changed(program: &str, from: &str, to: &str) -> String {
    assert!(program.contains(from), "no `{from}` in {program}");
    program.replace(from, to)
}

/// Writes each file, also one with a folder in its name.
pub fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
}
