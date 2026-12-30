mod process;

use std::fs;
use std::process::Command;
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
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("axiom-cli-{}-{id}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.ax"), source).unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args([args[0], "main.ax"]).args(&args[1..]);
    let (status, out, err) = process::run(command, &root);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        status.code(),
        Some(exit),
        "{args:?}: {source}\n{status}\nstdout: {out}\nstderr: {err}"
    );
    (out, err)
}
