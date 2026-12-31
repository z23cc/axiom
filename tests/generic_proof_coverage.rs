use serde_json::Value;
use std::{fs, path::Path, process::Command};

const WITH_DROP: &str = r#"
module m
struct D { a: u64 }
impl Drop for D { fn drop(self) { let y = self.a; } }
trait P { fn put(self) -> u64; }
struct S { a: u64 }
struct R { a: u64 }
impl P for S { fn put(self) -> u64 { self.a } }
impl P for R { fn put(self) -> u64 { self.a * 2 } }
fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } {
    let v = x.put();
    if v > 100 { 100 } else { v }
}
fn main() -> u64 { f(new S { a: 5 }) }
"#;

const WITH_OPTION: &str = r#"
module m
fn bad<T>(x: T) -> u64 ensures |r| { r == 1 } { 2 }
fn main() -> Option<u64> { Some(0) }
"#;

#[path = "support/process.rs"]
mod process;

#[path = "support/temp.rs"]
mod temp;
use temp::temp_path;

fn verify(file: &Path, source: &str, status: &str, expected: &[(&str, &str)]) {
    let dir = file.parent().unwrap();
    fs::write(file, source).unwrap();
    let ok = status == "OK";
    let check = |flags: &[&str]| -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
        cmd.env("AXIOM_PROOF_CACHE_DIR", dir)
            .arg("check")
            .arg(file)
            .arg("--json")
            .args(flags);
        let (exit, out, err) = process::run(cmd, dir);
        assert_eq!(
            exit.code(),
            Some(if ok { 0 } else { 2 }),
            "{flags:?}: {out}\n{err}"
        );
        serde_json::from_str(&out).unwrap()
    };
    // Check edits against the old cache before running fresh proofs.
    let incremental = check(&["--incremental"]);
    let cached = check(&[]);
    let fresh = check(&["--no-cache"]);
    let warm = check(&["--incremental"]);
    assert!(warm["z3_cache_hits"].as_u64().unwrap() > 0, "{warm}");

    let coverage = &fresh["proof_coverage"];
    let proven = expected.iter().filter(|(_, s)| *s == "PROVEN").count();
    assert_eq!(coverage["proven"], proven);
    assert_eq!(
        coverage["fallback_sim"],
        usize::from(status == "FALLBACK_SIM")
    );
    assert_eq!(
        coverage["proof_failed"],
        usize::from(status == "PROOF_FAILED")
    );
    for report in [&incremental, &warm] {
        assert_eq!(report["ok"], ok);
        assert_eq!(report["failed"], expected.len() - proven);
        assert_eq!(report["proven"], proven);
    }
    for report in [&cached, &fresh] {
        assert_eq!(report["status"], status, "{report}");
        let rows = report["tier1_verifications"].as_array().unwrap();
        assert_eq!(coverage["functions"], rows.len());
        let mut actual = Vec::new();
        for row in rows {
            let id = row["symbol"].as_str().unwrap().split('#').next().unwrap();
            if matches!(id.split("__$").next(), Some("m.f" | "m.bad")) {
                assert!(row["obligations_checked"].as_u64().unwrap() > 0);
                actual.push((id, row["status"].as_str().unwrap()));
            }
        }
        actual.sort_unstable();
        assert_eq!(actual, expected, "{report}");
    }
    for report in [&incremental, &cached, &fresh, &warm] {
        assert_eq!(&report["proof_coverage"], coverage);
        assert_rechecks(report, status);
    }
}

fn assert_rechecks(report: &Value, status: &str) {
    let rechecks = report["proof_rechecks"].as_array().unwrap();
    if status == "PROOF_FAILED" {
        assert!(rechecks.is_empty());
        return;
    }
    let mut instances = rechecks.iter().filter(|row| row["fn"] == "f__$S");
    let instance = instances.next().expect("missing S recheck");
    assert!(instances.next().is_none(), "duplicate S recheck");
    if status == "OK" {
        assert_eq!(instance["result"], "AGREES");
        assert_eq!(instance["runs"], 1000);
    } else {
        assert_eq!(instance["result"], "NOT_RUN");
        assert_eq!(instance["runs"], 0);
        let reason = instance["reason"].as_str().unwrap();
        assert!(
            reason.contains("`f`") && reason.contains("not proven"),
            "{reason}"
        );
    }
}

#[test]
fn unrelated_drop_preserves_template_and_concrete_proof_across_impl_edits() {
    let file = temp_path("main.ax");
    let unsafe_r = &[("m.f", "FALLBACK_SIM"), ("m.f__$S", "PROVEN")];
    verify(&file, WITH_DROP, "FALLBACK_SIM", unsafe_r);
    verify(
        &file,
        &WITH_DROP.replace("self.a * 2", "self.a"),
        "OK",
        &[("m.f", "PROVEN"), ("m.f__$S", "PROVEN")],
    );
    verify(&file, WITH_DROP, "FALLBACK_SIM", unsafe_r);
}

#[test]
fn option_specialization_preserves_uncalled_generic_contract() {
    verify(
        &temp_path("main.ax"),
        WITH_OPTION,
        "PROOF_FAILED",
        &[("m.bad", "PROOF_FAILED")],
    );
}

#[test]
fn uninstantiated_generic_impl_changes_only_the_template_proof() {
    use axiom::incremental::IncrementalDb;
    use axiom::smt::VerifyStatus::{FallbackSim, Proven};

    const SOURCE: &str = r#"module m
trait P { fn put(self) -> u64; }
struct S { a: u64 }
struct R<T> { a: u64, b: T }
impl P for S { fn put(self) -> u64 { self.a } }
$CANDIDATE
fn f<X: P>(x: X) -> u64 ensures |r| { r <= 100 } {
    let v = x.put();
    if v > 100 { 100 } else { v }
}
fn main() -> u64 { f(new S { a: 5 }) }
"#;
    const CANDIDATE: &str = "impl<T> P for R<T> { fn put(self) -> u64 { self.a * 2 } }";

    let mut db = IncrementalDb::new();
    for (stage, candidate, expected) in [
        ("before", "", Proven),
        ("added", CANDIDATE, FallbackSim),
        ("removed", "", Proven),
    ] {
        let module = axiom::parser::parse_module(&SOURCE.replace("$CANDIDATE", candidate)).unwrap();
        let report = db.check_incremental(&module);
        assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
        for (mode, rows) in [
            ("incremental", report.verifications),
            ("fresh", axiom::smt::verify_module(&module)),
        ] {
            for (name, status) in [("f", &expected), ("f__$S", &Proven)] {
                let mut matches = rows.iter().filter(|row| row.fn_name == name);
                let row = matches
                    .next()
                    .unwrap_or_else(|| panic!("{stage} {mode}: missing {name} in {rows:?}"));
                assert!(matches.next().is_none(), "{stage} {mode}: duplicate {name}");
                assert_eq!(&row.status, status, "{stage} {mode}: {row:?}");
            }
        }
    }
}

#[test]
fn template_and_instance_keep_generic_helper_and_struct_dependencies() {
    use axiom::incremental::IncrementalDb;
    use axiom::smt::VerifyStatus::{ProofFailed, Proven};

    const COMMON: &str = r#"module m
trait P { fn put(self) -> u64; }
struct S { a: u64 }
impl P for S { fn put(self) -> u64 { self.a } }
"#;
    const HELPER: &str = r#"fn helper<T>(x: T) -> u64 { 1 }
fn f<X: P>(x: X) -> u64 ensures |r| { r == 1 } { let v = x.put(); helper(x) }
fn main() -> Option<u64> { let y = f(new S { a: 5 }); Some(0) }
"#;
    const BOX: &str = r#"struct Box<T> { a: T }
fn f<X: P>(x: X, b: Box<u64>) -> u64 ensures |r| { r == b.a } { let v = x.put(); b.a }
fn main() -> u64 { let y = f(new S { a: 5 }, new Box<u64> { a: 5 }); 0 }
"#;

    let mut db = IncrementalDb::new();
    let changed = HELPER.replace("{ 1 }", "{ 2 }");
    for (case, body, expected) in [
        ("helper", HELPER, Proven),
        ("edited helper", changed.as_str(), ProofFailed),
        ("box", BOX, Proven),
    ] {
        let module = axiom::parser::parse_module(&format!("{COMMON}{body}")).unwrap();
        let report = db.check_incremental(&module);
        assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
        for (mode, rows) in [
            ("incremental", report.verifications),
            ("fresh", axiom::smt::verify_module(&module)),
        ] {
            for name in ["f", "f__$S"] {
                let mut found = rows.iter().filter(|row| row.fn_name == name);
                assert_eq!(
                    found.next().map(|row| &row.status),
                    Some(&expected),
                    "{case} {mode} {name}: {rows:?}"
                );
                assert!(found.next().is_none(), "{case} {mode}: duplicate {name}");
            }
        }
    }
}
