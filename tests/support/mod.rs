use std::fs;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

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

    // A concurrent Z3 worker can inherit a pipe writer on macOS and prevent EOF.
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&root)
        .env("TMPDIR", &root)
        .args([args[0], "main.ax"])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill().unwrap();
            child.wait().unwrap();
            fs::remove_dir_all(root).unwrap();
            panic!("{args:?} timed out: {source}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = fs::read_to_string(stdout).unwrap();
    let err = fs::read_to_string(stderr).unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        status.code(),
        Some(exit),
        "{args:?}: {source}\n{status}\nstdout: {out}\nstderr: {err}"
    );
    (out, err)
}
