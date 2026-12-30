use std::process::Command;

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

    assert_command(&help[build..verify], "build", &[]);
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
