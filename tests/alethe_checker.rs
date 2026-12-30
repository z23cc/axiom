use axiom::{alethe::check, sha256::sha256_hex};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const RULES: &str = include_str!("../src/cli/linear.rare");
const CASES: [(&str, &str, usize); 5] = [
    ("ledger/ledger.ax", "debit", 4),
    ("ledger/ledger.ax", "credit", 4),
    ("pure_core.ax", "remaining", 4),
    ("proof_views.ax", "choose", 2),
    ("proof_views.ax", "public_value", 1),
];

fn fixture(name: &str) -> PathBuf {
    Path::new("tests/fixtures/alethe").join(name)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("axiom-checker-{label}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn cli(cmd: &mut Command, error: Option<&str>) -> Value {
    let out = cmd.arg("--json").output().unwrap();
    assert_eq!(out.status.success(), error.is_none(), "{cmd:?}: {out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    if let Some(message) = error {
        assert_eq!(report["status"], "ERROR", "{report}");
        assert!(
            report["error"].as_str().unwrap().contains(message),
            "expected {message:?}, got {report}"
        );
    }
    report
}

fn digest(dir: &Path) -> String {
    sha256_hex(&fs::read(dir.join("manifest.json")).unwrap())
}

fn replay(dir: &Path, checker: Option<&str>, offline: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.arg("replay-proof")
        .arg(dir)
        .arg("--digest")
        .arg(digest(dir));
    if let Some(name) = checker {
        cmd.args(["--checker", name]);
    }
    if offline {
        cmd.env("PATH", "/nonexistent");
    }
    cmd
}

fn valid_replay(dir: &Path, function: &str, count: usize, checker: Option<&str>) {
    let property = if function == "public_value" {
        "public_return_independence"
    } else {
        "tier1"
    };
    let report = cli(&mut replay(dir, checker, checker.is_none()), None);
    assert_eq!(
        report,
        json!({
            "status": "VALID", "function": function, "property": property,
            "manifest_sha256": digest(dir), "obligations": count,
            "checker": checker.unwrap_or("builtin")
        })
    );
}

#[test]
fn default_replay_validates_all_bundles_without_external_tools() {
    for (_, name, count) in CASES {
        valid_replay(&fixture(name), name, count, None);
    }
}

#[test]
fn checker_selection_never_silently_falls_back() {
    let dir = fixture("debit");
    valid_replay(&dir, "debit", 4, None);
    for name in ["carcara", "both"] {
        cli(
            &mut replay(&dir, Some(name), true),
            Some("cannot run carcara"),
        );
    }
    let other = replay(&dir, Some("other"), true)
        .arg("--json")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&other.stderr);
    let reason = "--checker needs one of builtin, carcara, both, not 'other'";
    assert!(said.contains(reason), "{other:?}");
    assert_eq!(other.status.code(), Some(2), "{other:?}");
    assert!(other.stdout.is_empty(), "{other:?}");
    cli(
        Command::new(env!("CARGO_BIN_EXE_axiom")).args([
            "prove",
            "examples/ledger/ledger.ax",
            "--fn",
            "debit",
            "--checker",
            "builtin",
        ]),
        Some("--checker needs --alethe"),
    );
}

fn valid_pair(dir: &Path, index: usize) -> (String, String) {
    let problem = fs::read_to_string(dir.join(format!("{index}.smt2"))).unwrap();
    let proof = fs::read_to_string(dir.join(format!("{index}.alethe"))).unwrap();
    check(&problem, &proof, RULES).unwrap();
    (problem, proof)
}

fn edit(src: &str, old: &str, new: &str) -> String {
    let changed = src.replacen(old, new, 1);
    assert_ne!(changed, src, "no change replacing {old:?}");
    changed
}

#[track_caller]
fn reject(problem: &str, proof: &str, rules: &str, reason: &str) {
    let error = check(problem, proof, rules).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error}");
}

#[test]
fn steps_require_valid_conclusions_rules_and_visible_premises() {
    let (problem, proof) = valid_pair(&fixture("debit"), 0);
    for (old, new, reason) in [
        ("(= 0 0)", "(= 0 1)", "step t8 (refl): not an instance"),
        (
            "(>= balance amount)",
            "(> balance amount)",
            "not an instance of 'arith-elim-leq'",
        ),
        ("(t5 t11)", "(t5)", "expected at least two premises"),
        (
            ":rule refl",
            ":rule hole",
            "step t8 (hole): the proof has an unproven step",
        ),
        (
            ":rule refl",
            ":rule trust",
            "step t8 (trust): the proof has an unproven step",
        ),
        (":rule refl", ":rule unknown", "unsupported rule 'unknown'"),
        ("(t1 t3)", "(t1 t5)", "premise 't5' is not in scope"),
        ("step t8", "step t7", "duplicate step name"),
        (
            ":named @p_2",
            ":named @p_1",
            "conflicting definitions of '@p_1'",
        ),
    ] {
        reject(&problem, &edit(&proof, old, new), RULES, reason);
    }
}

#[test]
fn arithmetic_requires_exact_sums_and_multipliers() {
    let (problem, proof) = valid_pair(&fixture("credit"), 0);
    let changed = edit(
        &proof,
        "(* -18446744073709551616 (- amount",
        "(* 18446744073709551616 (- amount",
    );
    reject(
        &problem,
        &changed,
        RULES,
        "step t14 (poly_simp): the two sums differ",
    );

    let (problem, proof) = valid_pair(&fixture("remaining"), 2);
    let changed = edit(
        &proof,
        "la_generic :args (1 1 1 1/1)",
        "la_generic :args (2 1 1 1/1)",
    );
    reject(
        &problem,
        &changed,
        RULES,
        "scaled literals do not add up to a contradiction",
    );
    reject(
        &problem,
        &edit(&proof, ":rule la_generic", ":rule lia_generic"),
        RULES,
        "unsupported rule 'lia_generic'",
    );
}

#[test]
fn subproofs_close_scope_and_account_for_every_local_assumption() {
    let (problem, proof) = valid_pair(&fixture("remaining"), 2);
    for (old, new, reason) in [
        (
            "(t5.t4 t5.t5)",
            "(t5.t4 t5.t5.t59)",
            "premise 't5.t5.t59' is not in scope",
        ),
        (
            "(t5.a0 t5.a1 t5.a2)",
            "(t5.a0 t5.a1)",
            "must discharge exactly the local assumptions",
        ),
        (
            "@p_65 @p_30 @p_66 false",
            "@p_65 @p_30 false",
            "conclusion does not match the subproof",
        ),
        (
            "(anchor :step t5)",
            "(anchor :step t5 :args ((x Int)))",
            "unsupported or malformed command 'anchor'",
        ),
    ] {
        reject(&problem, &edit(&proof, old, new), RULES, reason);
    }
}

#[test]
fn rewrites_require_a_pinned_rule_and_well_sorted_arguments() {
    let (problem, proof) = valid_pair(&fixture("debit"), 0);
    reject(
        &problem,
        &proof,
        "",
        "unsupported rule 'rare_rewrite arith-elim-leq'",
    );
    let unknown = edit(&proof, "arith-elim-leq", "no-rule");
    reject(
        &problem,
        &unknown,
        RULES,
        "unsupported rule 'rare_rewrite no-rule'",
    );
    let wrong_sort = edit(
        &proof,
        r#""arith-elim-leq" amount"#,
        r#""arith-elim-leq" true"#,
    );
    reject(
        &problem,
        &wrong_sort,
        RULES,
        "'x' of 'arith-elim-leq' has the wrong sort",
    );
}

#[test]
fn assumptions_must_be_asserted_in_the_problem() {
    let (problem, proof) = valid_pair(&fixture("choose"), 0);
    let reason = "assume a2: not an assertion of the problem";
    reject(
        &problem,
        &edit(&proof, "(>= a 5)", "(>= a 6)"),
        RULES,
        reason,
    );
    reject(
        &edit(&problem, "(assert (>= a 5))", ""),
        &proof,
        RULES,
        reason,
    );
}

#[test]
fn only_a_final_empty_clause_completes_the_proof() {
    let (problem, proof) = valid_pair(&fixture("debit"), 0);
    let last = "(step t12 (cl) :rule resolution :premises (t5 t11))";
    let extra = format!("{last}\n(step t13 (cl (= 0 0)) :rule refl)");
    for replacement in ["", &extra] {
        reject(
            &problem,
            &edit(&proof, last, replacement),
            RULES,
            "last step does not derive the empty clause",
        );
    }
    reject(
        &problem,
        &format!("{proof} (extra)"),
        RULES,
        "expected one parenthesized list of commands",
    );
}

#[test]
fn rejects_unsupported_problem_commands_real_terms_and_excessive_depth() {
    let (problem, proof) = valid_pair(&fixture("debit"), 0);
    reject(
        &edit(&problem, "QF_LIA", "QF_LRA"),
        &proof,
        RULES,
        "expected (set-logic QF_LIA)",
    );
    reject(
        &edit(&problem, "(check-sat)", "(push 1) (check-sat)"),
        &proof,
        RULES,
        "unsupported command 'push'",
    );
    for real in ["1/2", "0.5"] {
        let changed = edit(&proof, "(= 0 0)", &format!("(= {real} {real})"));
        reject(
            &problem,
            &changed,
            RULES,
            &format!("unsupported integer literal {real}"),
        );
    }
    let deep = format!("{}true{}", "(not ".repeat(10_000), ")".repeat(10_000));
    reject(
        &problem,
        &edit(&proof, "(= 0 0)", &deep),
        RULES,
        "expression nested deeper than",
    );
}

fn debit_copy(label: &str) -> (Scratch, Value) {
    let dir = Scratch::new(label);
    for entry in fs::read_dir(fixture("debit")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), dir.0.join(entry.file_name())).unwrap();
    }
    valid_replay(&dir.0, "debit", 4, None);
    let manifest = serde_json::from_slice(&fs::read(dir.0.join("manifest.json")).unwrap()).unwrap();
    (dir, manifest)
}

#[test]
fn replay_rejects_changed_or_missing_rewrite_digest() {
    let (dir, mut manifest) = debit_copy("rules");
    let path = dir.0.join("manifest.json");
    let wrong = sha256_hex(b"other rules");
    assert_ne!(manifest["rules_sha256"], wrong);
    manifest["rules_sha256"] = json!(wrong);
    fs::write(&path, manifest.to_string()).unwrap();
    cli(
        &mut replay(&dir.0, None, true),
        Some("unsupported rewrite rule digest"),
    );

    manifest
        .as_object_mut()
        .unwrap()
        .remove("rules_sha256")
        .unwrap();
    fs::write(path, manifest.to_string()).unwrap();
    cli(
        &mut replay(&dir.0, None, true),
        Some("unsupported rule 'rare_rewrite arith-elim-leq'"),
    );
}

#[test]
fn replay_checks_proof_contents_even_after_rehashing() {
    let (dir, mut manifest) = debit_copy("rehash");
    let path = dir.0.join("0.alethe");
    let changed = edit(&fs::read_to_string(&path).unwrap(), "(= 0 0)", "(= 0 1)");
    fs::write(path, &changed).unwrap();
    cli(
        &mut replay(&dir.0, None, true),
        Some("digest mismatch for 0.alethe"),
    );

    manifest["obligations"][0]["proof_sha256"] = json!(sha256_hex(changed.as_bytes()));
    fs::write(dir.0.join("manifest.json"), manifest.to_string()).unwrap();
    cli(
        &mut replay(&dir.0, None, true),
        Some("built-in checker: proof: step t8 (refl): not an instance"),
    );
}

fn cross_check_mutations(dir: &Path, index: usize) {
    let (problem, proof) = valid_pair(dir, index);
    let (_, last) = proof.rsplit_once("(step ").unwrap();
    let last = format!("(step {last}");
    // Renaming the final step exercises the acceptance side of the comparison.
    for (old, new, expected) in [
        ("(step ", "(step renamed_", true),
        ("(cl)", "(cl true)", false),
        (":rule resolution", ":rule hole", false),
    ] {
        let changed = edit(&proof, &last, &edit(&last, old, new));
        let builtin = check(&problem, &changed, RULES);
        let path = dir.join(format!("{index}.alethe"));
        fs::write(&path, &changed).unwrap();
        let out = Command::new("carcara")
            .arg("check")
            .arg(&path)
            .arg(dir.join(format!("{index}.smt2")))
            .args(["--rare-file", "src/cli/linear.rare"])
            .output()
            .unwrap();
        let valid = out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "valid";
        assert_eq!(builtin.is_ok(), expected, "{path:?}, {new}: {builtin:?}");
        assert_eq!(valid, expected, "{path:?}, {new}: {out:?}");
    }
}

#[test]
#[ignore = "requires cvc5 and carcara on PATH"]
fn fresh_bundles_and_mutations_cross_check_with_carcara() {
    let root = Scratch::new("live");
    for (source, name, count) in CASES {
        let dir = root.0.join(name);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
        cmd.arg("prove")
            .arg(Path::new("examples").join(source))
            .args(["--fn", name, "--alethe"])
            .arg(&dir);
        if name == "public_value" {
            cmd.arg("--noninterference");
        }
        // Exercise both the prove default and built-in-only generation.
        let builtin_only = name == "debit";
        if builtin_only {
            cmd.args(["--checker", "builtin"]);
        }
        let report = cli(&mut cmd, None);
        assert_eq!(report["alethe"], "VALID");
        assert_eq!(
            report["checker"],
            if builtin_only { "builtin" } else { "carcara" }
        );
        assert_eq!(report["manifest_sha256"], digest(&dir));
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest.get("carcara").is_none(), builtin_only);
        for checker in ["builtin", "carcara", "both"] {
            valid_replay(&dir, name, count, Some(checker));
        }
        for index in 0..count {
            cross_check_mutations(&dir, index);
        }
    }
}
