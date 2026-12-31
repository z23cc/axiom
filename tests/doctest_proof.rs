#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use std::{fs, process::Command};

const PROVED: &str = "fn demo(x: u64) -> u64 ensures |r| { r == x } { x }";
const REFUTED: &str = "fn demo(x: u64) -> u64 ensures |r| { r > 0 } { x }";

fn doctest(mode: &str, example: &str, exit: i32) {
    let root = temp::temp_folder();
    let source = format!(
        "module guide\n/// ```axiom,{mode}\n/// {example}\n/// ```\nfn guide_item() -> u64 {{ 0 }}\n"
    );
    fs::write(root.join("main.ax"), &source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["doc", "main.ax", "-o", "site", "--test"]);
    let (status, out, err) = process::run(command, &root);
    assert_eq!(status.code(), Some(exit), "{source}\n{out}\n{err}");
    if exit == 0 {
        assert!(
            out.contains("doc tests: 1 passed, 0 ignored"),
            "{source}\n{out}"
        );
    } else {
        assert!(err.contains("main.ax:3"), "{source}\n{err}");
    }
}

#[test]
fn proof_modes_require_the_matching_verdict() {
    doctest("proof_pass", PROVED, 0);
    doctest("proof_pass", REFUTED, 1);
    for mode in ["proof_fail", "counterexample"] {
        doctest(mode, PROVED, 1);
        doctest(mode, REFUTED, 0);
    }
}

#[test]
fn proof_failures_match_expected_evidence_case_sensitively() {
    for mode in ["proof_fail", "counterexample"] {
        for (expected, exit) in [
            ("postcondition_violated", 0),
            ("condition_viol", 0),
            ("precondition_violated", 1),
            ("POSTCONDITION_VIOLATED", 1),
        ] {
            doctest(&format!("{mode},expected={expected}"), REFUTED, exit);
        }
    }
}

#[test]
fn tier_zero_errors_cannot_satisfy_proof_modes() {
    for mode in ["proof_pass", "proof_fail", "counterexample"] {
        doctest(mode, "fn demo(x: u64) -> u64 { true }", 1);
    }
}
