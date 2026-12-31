#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use crate::support;

use std::fmt::Write;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

const HELPERS: usize = 96;

fn program(edited: bool) -> String {
    let mut source = String::from("module startup\n");
    for i in 0..HELPERS {
        let input = if i % 8 == 0 {
            "x".to_owned()
        } else {
            format!("f{}(x)", i - 1)
        };
        // Grow a function inside a call chain so cached calls must be relocated.
        let result = if edited && i == 51 {
            "y *% 11 +% x"
        } else {
            "y"
        };
        writeln!(
            source,
            "fn f{i}(x: u64) -> u64 {{
    let mut y: u64 = {input};
    if y > {i} {{ y = y ^ {}; }} else {{ y = y +% {}; }}
    {result}
}}",
            2 * i + 3,
            i + 1
        )
        .unwrap();
    }
    source.push_str("fn main() -> u64 {\n    let mut sum: u64 = 0;\n");
    for i in (7..HELPERS).step_by(8) {
        writeln!(source, "    sum = sum +% f{i}({i});").unwrap();
    }
    source.push_str("    sum\n}\n");
    source
}

#[test]
fn branchy_calls_reuse_persistent_jit_cache_across_one_edit() {
    let root = std::env::temp_dir().join(format!("axiom-jit-startup-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let run = |flags: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&root)
            .env("TMPDIR", &root)
            .args(["run", "main.ax"])
            .args(flags)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    for (edited, expected, first_hits) in [(false, 1489, 0), (true, 1688, HELPERS)] {
        fs::write(root.join("main.ax"), program(edited)).unwrap();
        let interpreted = run(&[]);
        assert!(
            interpreted.trim_end().ends_with(&format!("=> {expected}")),
            "{interpreted}"
        );
        for hits in [first_hits, HELPERS + 1] {
            let jit = run(&["--jit"]);
            assert!(
                jit.trim_end()
                    .ends_with(&format!("fn-cache hits={hits}] => {expected}")),
                "edited={edited}, expected {hits} hits and {expected}, got {jit}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_long_function_does_not_slow_down_the_compiler() {
    let mut source = String::from("module long\nfn f(x: u64) -> u64 {\n    let mut s = x;\n");
    for i in 0..2000 {
        writeln!(
            source,
            "    let v{i} = s ^ {i}; if v{i} % 3 == 0 {{ s = s +% v{i}; }} else {{ s = s *% 3; }}"
        )
        .unwrap();
    }
    source.push_str("    s\n}\nfn main() -> u64 { f(7) }\n");
    let start = Instant::now();
    let (out, _) = support::cli(&source, &["run", "--jit"], 0);
    let time = start.elapsed();
    assert!(out.trim_end().ends_with("=> 3475823158275119055"), "{out}");
    assert!(time < Duration::from_secs(20), "{time:?}");
}
