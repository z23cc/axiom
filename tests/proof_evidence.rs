use crate::support;
use crate::temp;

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
    assert!(
        fail["error"]
            .as_str()
            .unwrap()
            .contains("postcondition_violated")
    );
    let trap = src.replace("x +% 0", "x + 1");
    let fail = prove(&trap, &flags, 2);
    assert!(fail["error"].as_str().unwrap().contains("PROOF_FAILED"));
    let restricted = src.replace("ensures", "requires { false } ensures");
    assert!(
        prove(&restricted, &flags, 2)["error"]
            .as_str()
            .unwrap()
            .contains("unrestricted")
    );
    let io = src.replace("ensures", "uses { Console } ensures");
    assert!(
        prove(&io, &flags, 2)["error"]
            .as_str()
            .unwrap()
            .contains("unsupported")
    );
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
fn main() -> u64 { s(\"a\").len() }";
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
fn a_test_counts_only_if_it_checks_something() {
    let id = "fn id(x: u64) -> u64 { x }\nfn main() -> u64 { 1 }\n";
    let empty = "test \"t\" { }";
    // Neither the prover nor the fuzzer can check `s`, but a call of it can.
    let promises = "fn s(x: str) -> str ensures |r| { r == x } { x }
        fn through(x: str) -> str { s(x) }
        fn main() -> u64 { 1 }";
    // The fuzzer has no value for `g`.
    let not_run = "fn one(g: fn(u64) -> u64) -> u64 ensures |r| { r == 1 } { 1 }
        fn main() -> u64 { 0 }";
    let mut faults = Vec::new();
    for (case, body, good, counted) in [
        ("empty", format!("{id}{empty}"), false, 0),
        (
            "no check",
            format!("{id}test \"t\" {{ let a = id(1); }}"),
            false,
            0,
        ),
        (
            "assert in a loop with 0 rounds",
            format!("{id}test \"t\" {{ for i in 0..0 {{ assert_eq(id(i), 1); }} }}"),
            false,
            0,
        ),
        (
            "assert",
            format!("{id}test \"t\" {{ assert(id(1) == 1); }}"),
            true,
            1,
        ),
        (
            "assert in a helper",
            format!("{id}fn look(x: u64) {{ assert_eq(id(x), x); }}\ntest \"t\" {{ look(1); }}"),
            true,
            1,
        ),
        (
            "assert in a method",
            format!(
                "{id}struct P {{ x: u64 }}\nimpl P {{ fn look(self) {{ assert(self.x == 1); }} }}
                test \"t\" {{ let p = new P {{ x: 1 }}; p.look(); }}"
            ),
            true,
            1,
        ),
        (
            "ensures behind a helper",
            format!("{promises}\ntest \"t\" {{ let a = through(\"a\"); }}"),
            true,
            1,
        ),
        (
            "a proof and an empty test",
            format!("{PROVEN}\n{empty}"),
            true,
            0,
        ),
        (
            "a proof that nothing ran",
            format!("{not_run}\n{empty}"),
            true,
            0,
        ),
        (
            "a proof and a failing test",
            format!("{PROVEN}\ntest \"t\" {{ assert(half(2) == 3); }}"),
            false,
            0,
        ),
    ] {
        let source = format!("module m\n{body}\n");
        let exit = Some(if good { 0 } else { 2 });
        let args = ["verify-loop", "--iters", "64", "--json"];
        let (status, out, err) = support::outcome(&source, &[], &args);
        let report: Value = serde_json::from_str(&out).unwrap_or_default();
        let ran = report["fuzz_total_execs"].as_u64().is_some_and(|n| n > 0);
        // No function here fails in the fuzzer, so it passes whenever it runs.
        if status.code() != exit
            || report["passed"] != good
            || report["tests_total"] != 1
            || report["tests_passed"] != counted
            || report["fuzz_passed"] != ran
        {
            faults.push(format!("{case}: {status}\n{out}{err}"));
        }
        // Without a run, `fuzz_passed` is false, and the program can pass nevertheless.
        if ran && ["assert", "a proof that nothing ran"].contains(&case) {
            faults.push(format!("{case}: the fuzzer ran\n{out}"));
        }
        let args = ["ship", "--iters", "64", "-o", "./prog"];
        let (status, out, err) = support::outcome(&source, &[], &args);
        if status.code() != exit {
            faults.push(format!("{case}: {status}\n{out}{err}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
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

mod source_replay {
    use super::*;
    use axiom::sha256::sha256_hex;
    use serde_json::json;
    use std::path::Path;

    const SOURCE: &str = "module m
fn f(a: bool, b: bool) -> bool requires { a, b } ensures |r| { r, b } { a }
fn g(x: bool, s: Secret<owner, bool>) -> bool { x }";

    // Small hand-written refutations keep the full CLI path testable without cvc5 or Carcara.
    fn bundle(dir: &Path, function: &str, property: &str, pairs: &[(&str, &str, &str)]) -> Value {
        fs::write(dir.join("main.ax"), SOURCE).unwrap();
        let mut obligations = vec![];
        for (id, (clause, problem, proof)) in pairs.iter().enumerate() {
            fs::write(dir.join(format!("{id}.smt2")), problem).unwrap();
            fs::write(dir.join(format!("{id}.alethe")), proof).unwrap();
            obligations.push(json!({
                "clause": clause, "problem_sha256": sha256_hex(problem.as_bytes()),
                "proof_sha256": sha256_hex(proof.as_bytes())
            }));
        }
        json!({
            "format": "axiom-alethe-1", "compiler": "fixture", "module": "m",
            "function": function, "property": property,
            "sources": {"m": sha256_hex(SOURCE.as_bytes())},
            "cvc5": "handwritten", "obligations": obligations
        })
    }

    fn tier1(dir: &Path) -> Value {
        let prefix = "(set-logic QF_LIA)\n(declare-const a!0 Bool)\n(declare-const b!1 Bool)\n(assert a!0)\n(assert b!1)\n";
        let problem = |v: &str| format!("{prefix}(assert (not {v}))\n(check-sat)\n");
        let proof = |v: &str| {
            format!(
                "((assume p {v})(assume q (not {v}))(step t (cl) :rule resolution :premises (p q)))"
            )
        };
        bundle(
            dir,
            "f",
            "tier1",
            &[
                ("ensures[0]: r", &problem("a!0"), &proof("a!0")),
                ("ensures[1]: b", &problem("b!1"), &proof("b!1")),
            ],
        )
    }

    fn replay(dir: &Path, manifest: &Value, source: bool, error: Option<&str>) -> Value {
        let bytes = serde_json::to_vec(manifest).unwrap();
        fs::write(dir.join("manifest.json"), &bytes).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
        cmd.current_dir(dir).args([
            "replay-proof",
            ".",
            "--json",
            "--digest",
            &sha256_hex(&bytes),
        ]);
        if source {
            cmd.args(["--source", "main.ax"]);
        } else {
            cmd.env("PATH", "");
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if error.is_some() { 2 } else { 0 }),
            "{out:?}"
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        if let Some(message) = error {
            assert_eq!(report["status"], "ERROR");
            assert!(
                report["error"].as_str().unwrap().contains(message),
                "{report}"
            );
        } else {
            assert_eq!(report["status"], "VALID");
            assert_eq!(report.get("source_checked"), source.then_some(&json!(true)));
        }
        report
    }

    #[test]
    fn regenerates_both_properties_and_checks_archived_proofs() {
        let dir = temp::temp_folder();
        let mut manifest = tier1(&dir);
        let report = replay(&dir, &manifest, true, None);
        assert_eq!(report["module"], "m");
        assert_eq!(report["manifest_compiler"], "fixture");
        assert_eq!(report["replay_compiler"], env!("AXIOM_BUILD_ID"));
        assert_eq!(report["obligations"], 2);
        fs::write(dir.join("1.alethe"), "changed").unwrap();
        replay(&dir, &manifest, true, Some("digest mismatch for 1.alethe"));
        manifest["obligations"][1]["proof_sha256"] = json!(sha256_hex(b"changed"));
        replay(
            &dir,
            &manifest,
            true,
            Some("obligation 1: built-in checker"),
        );

        let problem = "(set-logic QF_LIA)\n(declare-const x!0 Bool)\n(assert (not (= x!0 x!0)))\n(check-sat)\n";
        let proof = "((assume p (not (= x!0 x!0)))
                      (step q (cl (= x!0 x!0)) :rule refl)
                      (step t (cl) :rule resolution :premises (p q)))";
        let manifest = bundle(
            &dir,
            "g",
            "public_return_independence",
            &[("ensures[0]: $same", problem, proof)],
        );
        replay(&dir, &manifest, true, None);
    }

    #[test]
    fn offline_validity_does_not_imply_complete_source_coverage() {
        let dir = temp::temp_folder();
        let manifest = tier1(&dir);
        let mut incomplete = manifest.clone();
        incomplete["obligations"].as_array_mut().unwrap().pop();
        replay(&dir, &incomplete, false, None);
        replay(&dir, &incomplete, true, Some("obligation count mismatch"));

        // Replace the second problem and proof with a valid copy of the first, keeping its label.
        let mut repeated = manifest.clone();
        for (ext, key) in [("smt2", "problem_sha256"), ("alethe", "proof_sha256")] {
            fs::copy(dir.join(format!("0.{ext}")), dir.join(format!("1.{ext}"))).unwrap();
            repeated["obligations"][1][key] = manifest["obligations"][0][key].clone();
        }
        replay(&dir, &repeated, false, None);
        replay(
            &dir,
            &repeated,
            true,
            Some("obligation 1: source SMT problem mismatch"),
        );
    }

    #[test]
    fn checks_workspace_target_and_order_even_with_a_new_digest() {
        let dir = temp::temp_folder();
        let manifest = tier1(&dir);
        for (key, value, reason) in [
            ("module", "different", "entry module mismatch"),
            ("property", "unknown", "unsupported proof property"),
            ("function", "missing", "unknown function"),
        ] {
            let mut changed = manifest.clone();
            changed[key] = json!(value);
            replay(&dir, &changed, true, Some(reason));
        }
        let mut changed = manifest.clone();
        changed["obligations"].as_array_mut().unwrap().reverse();
        replay(
            &dir,
            &changed,
            true,
            Some("obligation 0: source clause mismatch"),
        );
        let mut extra = manifest.clone();
        extra["sources"]["extra"] = json!("unexpected");
        replay(&dir, &extra, true, Some("source digest set mismatch"));
        fs::write(dir.join("main.ax"), format!("{SOURCE}\n")).unwrap();
        replay(&dir, &manifest, true, Some("source digest set mismatch"));
    }
}

#[test]
#[ignore = "requires cvc5 and carcara on PATH"]
fn external_proof_round_trip_and_tamper_rejection() {
    let root = temp::temp_path("round_trip");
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
    let bound = run(&[
        "replay-proof",
        "bundle",
        "--digest",
        digest,
        "--source",
        "test.ax",
    ]);
    assert!(bound.status.success(), "{bound:?}");
    let report: Value = serde_json::from_slice(&bound.stdout).unwrap();
    assert_eq!(report["source_checked"], true);
    assert!(
        !run(&["prove", "test.ax", "--fn", "f", "--alethe", "bundle"])
            .status
            .success()
    );
    fs::write(root.join("bundle/1.alethe"), "changed").unwrap();
    let tampered = run(&args);
    assert!(!tampered.status.success());
    assert!(String::from_utf8_lossy(&tampered.stdout).contains("digest mismatch"));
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
        if !b { false } else { true }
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
