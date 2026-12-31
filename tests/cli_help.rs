use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "support/process.rs"]
mod process;

/// A new folder with a program in `main.ax`.
fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("axiom-line-{name}-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("main.ax"), PROGRAM).unwrap();
    folder
}

const PROGRAM: &str = "module m
fn expected_final_sum(n: u64) -> u64 { n }
fn on_init(node: u64, n: u64) uses { Net } { if node == 0 { Net.send(1, 1, 100, 1001); } }
fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses { Net } {}
fn node_metric(node: u64) -> u64 { 1 }
fn f(x: u64) -> u64 requires { x < 50 } ensures |r| { r > x } { x + 1 }
fn main() -> u64 { f(1) }";

/// The exit code, the output and the errors of `axiom` with the words of `line`.
fn axiom(folder: &Path, line: &str) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(line.split(' '));
    let (status, out, err) = process::run(command, folder);
    (status.code(), out, err)
}

fn assert_command(help: &str, command: &str, flags: &[&str]) {
    let mut lines = help.lines();
    let syntax = lines
        .find(|line| {
            line.strip_prefix("  axiom ")
                .and_then(|rest| rest.split_whitespace().next())
                == Some(command)
        })
        .unwrap_or_else(|| panic!("missing syntax for axiom {command}"));

    // Wrapped options belong to this command only until the next syntax line.
    let continuation = lines.take_while(|line| !line.starts_with("  axiom "));
    let tokens: Vec<_> = std::iter::once(syntax)
        .chain(continuation)
        .flat_map(|line| line.split([' ', '[', ']', '|', '\t']))
        .collect();
    for flag in flags {
        assert!(tokens.contains(flag), "missing {flag} for axiom {command}");
    }
}

#[test]
fn help_lists_commands_by_category_on_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");

    let help = String::from_utf8(output.stdout).unwrap();
    let [build, verify, ai, bench] = [
        "Build & Run",
        "Verify & Proof",
        "AI Agent Tools",
        "Bench & Sim",
    ]
    .map(|heading| {
        help.find(heading)
            .unwrap_or_else(|| panic!("missing heading {heading}"))
    });
    assert!(build < verify && verify < ai && ai < bench, "{help}");

    assert_command(
        &help[build..verify],
        "build",
        &["--object", "--emit-llvm", "--linker-script"],
    );
    assert_command(&help[build..verify], "run", &[]);
    assert_command(&help[verify..ai], "check", &["--strength"]);
    assert_command(
        &help[verify..ai],
        "prove",
        &["--alethe", "--noninterference"],
    );
    assert_command(&help[ai..bench], "holes", &["--live"]);
    assert_command(&help[ai..bench], "repo-map", &[]);
    assert_command(&help[bench..], "bench", &[]);
    assert_command(&help[bench..], "sim", &[]);
    assert_command(&help, "captures", &[]);
}

#[test]
fn no_arguments_prints_usage_to_stderr_and_fails() {
    let output = Command::new(env!("CARGO_BIN_EXE_axiom")).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_command(&String::from_utf8(output.stderr).unwrap(), "build", &[]);
}

#[test]
fn a_command_starts_only_with_a_line_that_fits_it() {
    let folder = folder("wrong");
    let app = "module app\nfn main() -> u64 { 42 }";
    std::fs::write(folder.join("app.ax"), app).unwrap();
    let mut wrong = Vec::new();
    for (line, reason) in [
        (
            "run main.ax --seed zz",
            "--seed needs a hexadecimal number, not 'zz'",
        ),
        (
            "sim main.ax --seeds 1O",
            "--seeds needs a whole number from 1 on, not '1O'",
        ),
        (
            "sim main.ax --seeds -5",
            "--seeds needs a whole number from 1 on, not '-5'",
        ),
        (
            "sim main.ax --seeds 0",
            "--seeds needs a whole number from 1 on, not '0'",
        ),
        ("sim main.ax --seed", "--seed needs a value"),
        (
            "cluster-sim main.ax --nodes three",
            "--nodes needs a whole number from 1 on, not 'three'",
        ),
        (
            "cluster-sim main.ax --nodes 0",
            "--nodes needs a whole number from 1 on, not '0'",
        ),
        (
            "cluster-sim main.ax --drop-pct 200",
            "--drop-pct needs a whole number from 0 to 100, not '200'",
        ),
        (
            "cluster-sim main.ax --nodse 5",
            "unknown option '--nodse'. Valid options: --nodes, --seeds, --drop-pct, --dup-pct, --seed, --json",
        ),
        (
            "run app.ax --fast",
            "unknown option '--fast'. Valid options: --jit, --fn, --seed, --db",
        ),
        (
            "fmt app.ax --json",
            "unknown option '--json'. Valid options: none",
        ),
        (
            "prove app.ax --bad",
            "unknown option '--bad'. Valid options: --fn, --noninterference, --alethe, --checker, --json",
        ),
        ("compare --json", "--quick and --json need --arena"),
        (
            "fuzz main.ax --iters abc",
            "--iters needs a whole number from 1 on, not 'abc'",
        ),
        (
            "sim main.ax --seeds 3 --seeds=3",
            "--seeds may only be given once",
        ),
        ("check main.ax --json=1", "--json needs no value, not '1'"),
        ("check --json", "needs 1 argument(s), but got 0"),
        ("check main.ax main.ax", "needs 1 argument(s), but got 2"),
        ("init one two", "needs 0 to 1 argument(s), but got 2"),
        ("pkg a b", "two arguments need 'check' first, not 'a'"),
        (
            "build app.ax --target foo",
            "--target needs one of native, arm64-fast, x86_64-fast, wasm, wasi, aarch64-unknown-none, x86_64-unknown-none, riscv64-unknown-none, not 'foo'",
        ),
        (
            "migrate main.ax --from cobol",
            "--from needs one of auto, python, go, rust, not 'cobol'",
        ),
        (
            "build app.ax --fast --target wasm",
            "--fast and --target exclude each other",
        ),
    ] {
        let command = line.split(' ').next().unwrap();
        let error = format!("axiom {command}: {reason}\n");
        let (code, out, err) = axiom(&folder, line);
        let said = err.replace("See axiom --help\n", "");
        if (code, out.as_str(), said) != (Some(2), "", error) {
            wrong.push((line, code, out, err));
        }
    }
    let files = std::fs::read_dir(&folder).unwrap();
    let mut files: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
    files.sort();
    std::fs::remove_dir_all(folder).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
    // The last two take the output of the commands.
    assert_eq!(files, ["app.ax", "main.ax", "stderr", "stdout"]);
}

#[test]
fn a_package_command_without_a_folder_takes_the_current_one() {
    let folder = folder("package");
    std::fs::remove_file(folder.join("main.ax")).unwrap();
    let init = axiom(&folder, "init --name foo");
    let manifest = std::fs::read_to_string(folder.join("axiom.toml"));
    let option = folder.join("--name").exists();
    let check = axiom(&folder, "pkg check --json");
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!((init.0, option), (Some(0), false), "{init:?}");
    assert!(manifest.unwrap().contains("\nname = \"foo\"\n"));
    let report: serde_json::Value = serde_json::from_str(&check.1).unwrap_or_default();
    assert_eq!(report["package"], "foo", "{check:?}");
}

#[test]
fn an_option_takes_its_value_in_both_forms_and_stands_anywhere() {
    let folder = folder("forms");
    let mut wrong = Vec::new();
    for (usual, part, others) in [
        (
            "sim main.ax --seeds 3",
            "3 deterministic seeds",
            [
                "sim main.ax --seeds=3",
                "sim --seeds 3 main.ax",
                "sim --seeds=3 main.ax",
            ],
        ),
        (
            "slice main.ax f --budget 90 --json",
            "\"budget_tokens\": 90",
            [
                "slice main.ax f --json --budget=90",
                "slice --json main.ax --budget 90 f",
                "slice --budget=90 --json main.ax f",
            ],
        ),
    ] {
        let expected = axiom(&folder, usual);
        assert_eq!(expected.0, Some(0), "{usual}: {expected:?}");
        assert!(expected.1.contains(part), "{usual}: {expected:?}");
        for line in others {
            let found = axiom(&folder, line);
            if found != expected {
                wrong.push((line, found));
            }
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_program_that_fails_its_check_is_not_simulated_or_fuzzed() {
    let folder = folder("refused");
    let refused = format!("{PROGRAM}\nfn wrong() -> u64 {{ \"text\" }}");
    std::fs::write(folder.join("refused.ax"), refused).unwrap();
    let mut wrong = Vec::new();
    for (command, options, verdict) in [
        ("sim", "--seeds 2", "Sim-Verified"),
        ("cluster-sim", "--seeds 2", "CLUSTER_VERIFIED"),
        ("fuzz", "--iters 100", "FUZZ_PASS"),
    ] {
        let right = axiom(&folder, &format!("{command} main.ax {options}"));
        let refused = axiom(&folder, &format!("{command} refused.ax {options}"));
        let error = format!("{command} error: Tier 0 check failed:\n[RETURN_TYPE_MISMATCH] ");
        if right.0 != Some(0)
            || !right.1.contains(verdict)
            || (refused.0, refused.1.as_str()) != (Some(1), "")
            || !refused.2.starts_with(&error)
        {
            wrong.push((command, right, refused));
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn every_command_knows_the_options_that_the_usage_text_names() {
    let folder = folder("usage");
    let (_, help, _) = axiom(&folder, "--help");
    let mut named: Vec<(&str, &str)> = Vec::new();
    let mut values: Vec<(&str, &str, &str)> = Vec::new();
    let mut command = "";
    for line in help.lines() {
        // Other lines explain an option, perhaps one of another command.
        let syntax = if let Some(rest) = line.strip_prefix("  axiom ") {
            command = rest.split(' ').next().unwrap();
            rest
        } else if line.starts_with(&" ".repeat(21)) {
            line
        } else {
            continue;
        };
        let words = syntax.split([' ', '[', ']', '(', ')', '|']);
        named.extend(
            words
                .filter(|w| w.starts_with('-') && *w != "--")
                .map(|option| (command, option)),
        );
        for option in ["--target", "--from", "--emit"] {
            if let Some((_, rest)) = syntax.split_once(&format!("{option} ")) {
                let list = rest.split([' ', ']']).next().unwrap();
                values.extend(list.split('|').map(|value| (command, option, value)));
            }
        }
    }
    for last in [("prove", "--json"), ("diff-fuzz", "--json")] {
        assert!(named.contains(&last), "{last:?} is not in {named:?}");
    }
    for last in [
        ("build", "--target", "wasi"),
        ("build", "--emit", "component"),
        ("migrate", "--from", "rust"),
    ] {
        assert!(values.contains(&last), "{last:?} is not in {values:?}");
    }
    let mut wrong = Vec::new();
    for (command, option, value) in values {
        let line = format!("{command} main.ax {option}={value} {option}");
        let (_, out, err) = axiom(&folder, &line);
        if !err.contains("may only be given once") {
            wrong.push((command, option, line + ": " + &out + &err));
        }
    }
    for (command, option) in named {
        // No command starts with an option that it gets twice.
        let (code, out, err) = axiom(&folder, &format!("{command} main.ax {option} {option}"));
        let known = [
            format!("axiom {command}: {option} may only be given once"),
            format!("axiom {command}: {option} needs "),
        ];
        if code != Some(2) || !known.iter().any(|text| err.starts_with(text)) {
            wrong.push((command, option, out + &err));
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
