use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Run `command` in the folder `root`, which also takes its output and its temporary files.
pub fn run(mut command: Command, root: &Path) -> (ExitStatus, String, String) {
    // A concurrent Z3 worker can inherit a pipe writer on macOS and prevent EOF.
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let mut child = command
        .current_dir(root)
        .process_group(0)
        .env("TMPDIR", root)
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
            // The program that `--run` started has to end too.
            // SAFETY: `child` leads this group, and nothing has waited for it.
            assert_eq!(unsafe { kill(-(child.id() as i32), 9) }, 0);
            child.wait().unwrap();
            fs::remove_dir_all(root).unwrap();
            panic!("{command:?} timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = fs::read_to_string(stdout).unwrap();
    let err = fs::read_to_string(stderr).unwrap();
    (status, out, err)
}
