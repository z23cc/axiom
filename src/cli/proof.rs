//! Optional, per-function SMT evidence. Only a successful recheck of *every*
//! obligation publishes a manifest. Ordinary builds need neither external tool.
use crate::sha256::sha256_hex;
use crate::smt::{proof, VerifyStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io::Write, path::Path, process::Command};

const FORMAT: &str = "axiom-alethe-1";
const LINEAR_RULES: &str = include_str!("linear.rare");

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    compiler: String,
    module: String,
    function: String,
    property: String,
    sources: BTreeMap<String, String>,
    cvc5: String,
    carcara: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules_sha256: Option<String>,
    obligations: Vec<Evidence>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    clause: String,
    problem_sha256: String,
    proof_sha256: String,
}

fn execute(cmd: &mut Command) -> Result<String, String> {
    let tool = cmd.get_program().to_string_lossy().into_owned();
    let output = cmd
        .output()
        .map_err(|e| format!("cannot run {tool}: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{tool} failed ({}): {}",
            output.status,
            error.trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("{tool}: {e}"))
}

fn version(tool: &str) -> Result<String, String> {
    execute(Command::new(tool).arg("--version"))?
        .lines()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("{tool}: missing version"))
}

fn require_valid(reply: &str) -> Result<(), String> {
    match reply.trim() {
        "valid" => Ok(()),
        "holey" => Err("Carcara reported holey: incomplete proof".into()),
        other => Err(format!("unexpected Carcara response: {other:?}")),
    }
}

fn check_files(dir: &Path, id: usize, rules: Option<&str>) -> Result<(), String> {
    let mut cmd = Command::new("carcara");
    cmd.current_dir(dir)
        .args(["check", &format!("{id}.alethe"), &format!("{id}.smt2")]);
    if let Some(digest) = rules {
        if digest != sha256_hex(LINEAR_RULES.as_bytes()) {
            return Err("unsupported rewrite rule digest".into());
        }
        // Rules are part of the checker configuration. Never read them from the bundle.
        const _: () = assert!(LINEAR_RULES.len() < 4096);
        let (input, mut writer) = std::io::pipe().map_err(|e| e.to_string())?;
        writer
            .write_all(LINEAR_RULES.as_bytes())
            .map_err(|e| e.to_string())?;
        drop(writer);
        cmd.args(["--rare-file", "/dev/stdin"]).stdin(input);
    }
    // Carcara can exit successfully for a proof containing holes.
    let reply = execute(&mut cmd)?;
    require_valid(&reply).map_err(|e| format!("obligation {id}: {e}"))
}

fn write_bundle(
    dir: &Path,
    mut manifest: Manifest,
    queries: Vec<proof::Query>,
) -> Result<String, String> {
    fs::create_dir(dir).map_err(|e| format!("expected a new evidence directory: {e}"))?;
    // Keep every input available for diagnosis if a checker stops at an earlier clause.
    for (id, query) in queries.iter().enumerate() {
        let problem = dir.join(format!("{id}.smt2"));
        fs::write(&problem, &query.problem).map_err(|e| e.to_string())?;
    }
    for (id, query) in queries.into_iter().enumerate() {
        let out = execute(Command::new("cvc5").current_dir(dir).args([
            "--produce-proofs",
            "--dump-proofs",
            "--proof-format-mode=alethe",
            "--proof-granularity=dsl-rewrite",
            "--tlimit=5000",
            &format!("{id}.smt2"),
        ]))?;
        let bytes = out
            .strip_prefix("unsat\n")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("obligation {id}: cvc5 did not supply an unsat proof"))?;
        fs::write(dir.join(format!("{id}.alethe")), bytes).map_err(|e| e.to_string())?;
        check_files(dir, id, manifest.rules_sha256.as_deref())?;
        manifest.obligations.push(Evidence {
            clause: query.clause,
            problem_sha256: sha256_hex(query.problem.as_bytes()),
            proof_sha256: sha256_hex(bytes.as_bytes()),
        });
    }
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(dir.join("manifest.json"), &bytes).map_err(|e| e.to_string())?;
    Ok(sha256_hex(&bytes))
}

fn replay(dir: &Path, digest: &str) -> Result<Value, String> {
    let bytes = fs::read(dir.join("manifest.json")).map_err(|e| e.to_string())?;
    if sha256_hex(&bytes) != digest {
        return Err("manifest digest mismatch".into());
    }
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if m.format != FORMAT || m.obligations.is_empty() || m.sources.is_empty() {
        return Err("unsupported or empty evidence manifest".into());
    }
    for (id, ob) in m.obligations.iter().enumerate() {
        for (ext, expected) in [("smt2", &ob.problem_sha256), ("alethe", &ob.proof_sha256)] {
            let bytes = fs::read(dir.join(format!("{id}.{ext}"))).map_err(|e| e.to_string())?;
            if sha256_hex(&bytes) != *expected {
                return Err(format!("digest mismatch for {id}.{ext}"));
            }
        }
        check_files(dir, id, m.rules_sha256.as_deref())?;
    }
    Ok(
        json!({"status":"VALID", "function":m.function, "property":m.property,
        "manifest_sha256":digest, "obligations":m.obligations.len()}),
    )
}

pub(super) fn run(cmd: &str, path: &Path, args: &[String]) -> Result<Value, String> {
    // A misspelled property must never silently run the ordinary proof.
    let mut options = BTreeMap::new();
    let mut rest = args[3..].iter().map(String::as_str);
    while let Some(flag) = rest.next() {
        let value = match (cmd, flag) {
            (_, "--json") | ("prove", "--noninterference") => "",
            ("prove", "--fn" | "--alethe") | ("replay-proof", "--digest") => rest
                .next()
                .filter(|s| !s.is_empty() && !s.starts_with('-'))
                .ok_or_else(|| format!("expected {flag} <value>"))?,
            _ => return Err(format!("unexpected argument {flag}")),
        };
        if options.insert(flag, value).is_some() {
            return Err(format!("duplicate {flag}"));
        }
    }
    if cmd == "replay-proof" {
        return replay(path, options.get("--digest").ok_or("missing --digest")?);
    }
    let ws = crate::workspace::load_workspace(path)?;
    let tier0 = crate::check::check_module(&ws.merged);
    if let Some(d) = tier0.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!("{}: {}", d.code, d.message));
    }
    if tier0.stopped || !tier0.holes.is_empty() {
        return Err("expected a complete, well-typed module".into());
    }
    if cmd == "captures" {
        return serde_json::to_value(crate::check::capture_report(&ws.merged))
            .map_err(|e| e.to_string());
    }
    let name = *options.get("--fn").ok_or("missing --fn")?;
    let ni = options.contains_key("--noninterference");
    let dir = options.get("--alethe");
    let property = if ni {
        "public_return_independence"
    } else {
        "tier1"
    };
    let (result, queries) = proof::run(&ws.merged, name, ni, dir.is_some())?;
    if result.status != VerifyStatus::Proven || result.obligations_checked == 0 {
        let reason = result
            .counterexample
            .map(|c| c.fault)
            .or(result.note)
            .unwrap_or_default();
        return Err(format!(
            "{name}: {property} {}: {reason}",
            result.status.as_str()
        ));
    }
    let mut report = json!({"function":name,"property":property,"status":"PROVEN",
        "obligations":result.obligations_checked});
    if let Some(dir) = dir {
        if queries.len() != result.obligations_checked {
            return Err("incomplete list of proof obligations".into());
        }
        let manifest = Manifest {
            format: FORMAT.into(),
            compiler: env!("AXIOM_BUILD_ID").into(),
            module: ws.entry_module,
            function: name.into(),
            property: property.into(),
            sources: ws
                .files
                .iter()
                .map(|(name, (_, src, _))| (name.clone(), sha256_hex(src.as_bytes())))
                .collect(),
            cvc5: version("cvc5")?,
            carcara: version("carcara")?,
            rules_sha256: Some(sha256_hex(LINEAR_RULES.as_bytes())),
            obligations: vec![],
        };
        let digest = write_bundle(Path::new(dir), manifest, queries)?;
        report["manifest_sha256"] = json!(digest);
        report["alethe"] = json!("VALID");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linear_rules_are_unconditional_integer_or_boolean_identities() {
        let mut lines = LINEAR_RULES.lines();
        let mut seen = 0;
        while let Some(declaration) = lines.next() {
            let (name, params) = declaration
                .strip_prefix("(declare-rare-rule ")
                .unwrap()
                .split_once(' ')
                .unwrap();
            let variables = match params {
                "((x Int) (y Int))" => "(x y)",
                "((p Bool))" => "(p)",
                "((p Bool) (x Int))" => "(p x)",
                "((x Int))" => "(x)",
                "((p Bool) (x Int) (y Int))" => "(p x y)",
                _ => panic!("unrecognized sorts for {name}"),
            };
            let conclusion = lines
                .next()
                .unwrap()
                .strip_prefix(&format!("  :args {variables} :conclusion "))
                .unwrap()
                .strip_suffix(')')
                .unwrap();
            let query = format!("(set-logic QF_LIA)\n(declare-const x Int)\n(declare-const y Int)\n(declare-const p Bool)\n(assert (not {conclusion}))\n(check-sat)\n");
            assert_eq!(
                crate::z3_pool::query_z3(&query, None).unwrap().status,
                "unsat",
                "{name}"
            );
            seen += 1;
        }
        assert_eq!(seen, 11);
    }

    #[test]
    fn replay_never_loads_rules_supplied_by_the_bundle() {
        let err = check_files(Path::new("."), 0, Some("unknown")).unwrap_err();
        assert_eq!(err, "unsupported rewrite rule digest");
    }

    #[test]
    fn only_a_complete_checker_verdict_is_accepted() {
        assert!(require_valid("valid\n").is_ok());
        for reply in ["invalid", "holey", "valid\nholey", "", "unknown"] {
            assert!(require_valid(reply).is_err());
        }
    }
}
