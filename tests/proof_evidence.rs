mod support;

use serde_json::Value;
use std::{fs, process::Command};

fn prove(src: &str, flags: &[&str], code: i32) -> Value {
    let mut args = vec!["prove", "--fn", "f", "--json"];
    args.extend_from_slice(flags);
    let (output, _) = support::cli(src, &args, code);
    serde_json::from_str(&output).unwrap()
}

#[test]
fn product_shares_public_inputs_and_checks_both_implementations() {
    // Even an explicit release is subject to this stricter, opt-in policy.
    let src = "module product
        fn f(x: u64, a: Secret<owner, u64>, b: Secret<owner, u64>) -> u64
        ensures |r| { r == x } {
            let k = audit declassify(b);
            if k == 0 { x } else { x +% 0 }
        }";
    let flags = ["--noninterference"];
    let pass = prove(src, &flags, 0);
    assert_eq!(pass["status"], "PROVEN");
    assert_eq!(pass["property"], "public_return_independence");
    // The unchanged postcondition is false here. Assuming it in both runs
    // would incorrectly prove independence of the actual result.
    let bad = src.replace("x +% 0", "x +% 1");
    let fail = prove(&bad, &flags, 2);
    assert!(fail["error"]
        .as_str()
        .unwrap()
        .contains("postcondition_violated"));
    let trap = src.replace("x +% 0", "x + 1");
    let fail = prove(&trap, &flags, 2);
    assert!(fail["error"].as_str().unwrap().contains("PROOF_FAILED"));
    let restricted = src.replace("ensures", "requires { false } ensures");
    assert!(prove(&restricted, &flags, 2)["error"]
        .as_str()
        .unwrap()
        .contains("unrestricted"));
    let io = src.replace("ensures", "uses { Console } ensures");
    assert!(prove(&io, &flags, 2)["error"]
        .as_str()
        .unwrap()
        .contains("unsupported"));
}

#[test]
fn proof_commands_fail_closed() {
    let src = "module m fn f(x: u64) -> u64 ensures |r| { r == x } { x }";
    assert_eq!(prove(src, &[], 0)["status"], "PROVEN");
    for (flag, reason) in [
        ("--fn=f", "--fn may only be given once"),
        ("--non-interference", "unknown option '--non-interference'"),
        ("--alethe", "--alethe needs a value"),
    ] {
        let args = ["prove", "--fn", "f", "--json", flag];
        let (out, err) = support::cli(src, &args, 2);
        assert!(out.is_empty() && err.contains(reason), "{flag}: {out}{err}");
    }
    assert_eq!(prove(src, &["--noninterference"], 2)["status"], "ERROR");
    assert_eq!(
        prove(&src.replace("r == x", "r != x"), &[], 2)["status"],
        "ERROR"
    );
    let (out, _) = support::cli(
        "module m fn f(x: u64) -> u64 { x }",
        &["captures", "--json"],
        0,
    );
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["functions"][0]["name"], "f");
}

/// Run `args` on every program. The exit code and `field` of the report have to say whether the
/// program is good.
fn assert_verdicts(args: &[&str], field: &str, programs: &[(&str, bool)]) {
    for (body, good) in programs {
        let src = format!("module m\n{body}\n");
        let (out, _) = support::cli(&src, args, if *good { 0 } else { 2 });
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(report[field], *good, "{args:?}: {src}\n{out}");
    }
}

const PROVEN: &str = "fn half(x: u64) -> u64 requires { x < 9 } ensures |r| { r <= x } { x / 2 }
fn main() -> u64 { half(4) }";
const REFUTED: &str =
    "fn f(x: u64) -> u64 requires { x < 10 } ensures |r| { r == x * 3 && r == 7 } { x }
fn main() -> u64 { 1 }";
/// The prover cannot decide this postcondition, and it is false.
const INCONCLUSIVE: &str = "fn s(x: str) -> str ensures |r| { r == x } { \"no\" }
fn main() -> u64 { Str.len(s(\"a\")) }";
const WITHOUT_EVIDENCE: &str = "fn main() -> u64 { let a = 0; 5 / a }";

#[test]
fn fix_calls_a_program_proven_only_with_a_proof() {
    let programs = [
        (PROVEN, true),
        (REFUTED, false),
        (INCONCLUSIVE, false),
        (WITHOUT_EVIDENCE, false),
    ];
    assert_verdicts(&["fix", "--json"], "fully_proven", &programs);
}

#[test]
fn heal_passes_only_a_program_that_passes_check() {
    let unknown = REFUTED.replace("{ 1 }", "{ undefined_thing(f(1)) }");
    let programs = [
        (PROVEN, true),
        (REFUTED, false),
        (INCONCLUSIVE, false),
        (unknown.as_str(), false),
    ];
    for (body, good) in programs {
        let check = if good { 0 } else { 2 };
        support::cli(&format!("module m\n{body}\n"), &["check"], check);
    }
    assert_verdicts(&["heal", "--json"], "audit_gate_passed", &programs);
}

#[test]
fn a_type_that_is_defined_by_itself_is_an_error_and_no_crash() {
    let src = "module m\ntype A = A;\nfn f(a: A) {}\n";
    let (_, err) = support::cli(src, &["infer-specs"], 1);
    assert!(err.contains("RECURSIVE_TYPE_ALIAS"), "{err}");
    let (out, _) = support::cli(src, &["heal"], 2);
    assert!(out.contains("FAILED"), "{out}");
}

#[test]
fn verify_loop_passes_only_with_a_proof_or_a_test() {
    let tested = "fn id(x: u64) -> u64 { x } test \"id\" { assert_eq(id(1), 1); }";
    let programs = [
        (PROVEN, true),
        (tested, true),
        (REFUTED, false),
        (INCONCLUSIVE, false),
        (WITHOUT_EVIDENCE, false),
    ];
    for iters in ["1", "64"] {
        let args = ["verify-loop", "--iters", iters, "--json"];
        assert_verdicts(&args, "passed", &programs);
    }
}

#[test]
fn replay_rejects_empty_or_mismatched_evidence_before_starting_a_checker() {
    let empty = r#"{"format":"axiom-alethe-1","compiler":"a","module":"m","function":"f","property":"tier1","sources":{"m":"s"},"cvc5":"c","carcara":"r","obligations":[]}"#;
    let digest = axiom::sha256::sha256_hex(empty.as_bytes());
    let root = std::env::temp_dir().join(format!("axiom-empty-proof-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("manifest.json"), empty).unwrap();
    for (pin, message) in [
        ("bad", "digest mismatch"),
        (digest.as_str(), "empty evidence"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .arg("replay-proof")
            .arg(&root)
            .args(["--digest", pin, "--json"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(message),
            "{out:?}"
        );
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires cvc5 and carcara on PATH"]
fn external_proof_round_trip_and_tamper_rejection() {
    let root = std::env::temp_dir().join(format!("axiom-alethe-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let src = root.join("test.ax");
    fs::write(
        &src,
        "module m fn f(a: bool, b: bool) -> bool requires { a, b } ensures |r| { r, b } { a }",
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&root)
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let out = run(&["prove", "test.ax", "--fn", "f", "--alethe", "bundle"]);
    assert!(out.status.success(), "{out:?}");
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["obligations"], 2);
    let digest = info["manifest_sha256"].as_str().unwrap();
    let args = ["replay-proof", "bundle", "--digest", digest];
    assert!(run(&args).status.success());
    assert!(
        !run(&["prove", "test.ax", "--fn", "f", "--alethe", "bundle"])
            .status
            .success()
    );
    fs::write(root.join("bundle/1.alethe"), "changed").unwrap();
    let tampered = run(&args);
    assert!(!tampered.status.success());
    assert!(String::from_utf8_lossy(&tampered.stdout).contains("digest mismatch"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bool_match_scalar_prove_accepts_both_orders_and_rejects_false_claims() {
    let (out, _) = support::cli(
        include_str!("../examples/pure_core.ax"),
        &["prove", "--fn", "remaining", "--json"],
        0,
    );
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "PROVEN");
    assert_eq!(report["obligations"], 5);

    let src = "module m fn f(b: bool) -> bool ensures |r| { r == b } {
        match b { false => false, true => true }
    }";
    assert_eq!(prove(src, &[], 0)["status"], "PROVEN");
    let wrong = src.replace("true => true", "true => false");
    for flags in [&[][..], &["--alethe", "bundle"]] {
        let fail = prove(&wrong, flags, 2);
        assert!(
            fail["error"]
                .as_str()
                .unwrap()
                .contains("postcondition_violated"),
            "{fail}"
        );
    }
}

#[test]
fn bool_match_prove_rejects_ill_typed_and_unsupported_targets() {
    for (body, expected) in [
        ("match b { true => 1, false => b }", "TYPE_MISMATCH"),
        ("match b { true => 1 }", "MATCH_NON_EXHAUSTIVE"),
        ("match b { true => 1, _ => 0 }", "unsupported proof target"),
        (
            "match b { true if x > 0 => 1, false => 0 }",
            "unsupported proof target",
        ),
        (
            "match b { true if b => 1, true => 0, false => 0 }",
            "unsupported proof target",
        ),
        ("match x { 0 => 1, _ => 0 }", "unsupported proof target"),
        (
            "match id(b) { true => 1, false => 0 }",
            "unsupported proof target",
        ),
        (
            "match b { true => 1, false => value(x) }",
            "unsupported proof target",
        ),
    ] {
        let src = format!(
            "module m
            fn id(b: bool) -> bool {{ b }}
            fn value(x: u64) -> u64 {{ x }}
            fn f(b: bool, x: u64) -> u64 ensures |r| {{ r <= 1 }} {{ {body} }}"
        );
        let report = prove(&src, &["--alethe", "bundle"], 2);
        assert!(
            report["error"].as_str().unwrap().contains(expected),
            "{body}: {report}"
        );
    }
}

#[test]
#[ignore = "requires cvc5 and carcara on PATH"]
fn bool_match_remaining_alethe_round_trip() {
    let dir = std::env::temp_dir().join(format!("axiom-remaining-{}", std::process::id()));
    let (out, _) = support::cli(
        include_str!("../examples/pure_core.ax"),
        &[
            "prove",
            "--fn",
            "remaining",
            "--alethe",
            dir.to_str().unwrap(),
            "--json",
        ],
        0,
    );
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["alethe"], "VALID");
    assert_eq!(report["obligations"], 5);
    let replay = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("replay-proof")
        .arg(&dir)
        .args([
            "--digest",
            report["manifest_sha256"].as_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let verified: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(verified["status"], "VALID");
    assert_eq!(verified["function"], "remaining");
    assert_eq!(verified["obligations"], 5);
}
