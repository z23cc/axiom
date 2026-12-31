//! Optional, per-function SMT evidence. Only a successful recheck of *every*
//! obligation publishes a manifest. Ordinary builds need neither external tool.
//! Replay uses the built-in checker unless asked for Carcara.
use super::flag_val;
use crate::alethe;
use crate::sha256::sha256_hex;
use crate::smt::{VerifyStatus, proof};
use crate::workspace::LoadedWorkspace;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
    /// Absent when only the built-in checker, identified by `compiler`, ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carcara: Option<String>,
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

#[derive(Clone, Copy, PartialEq)]
enum Checker {
    Builtin,
    Carcara,
    Both,
}

impl Checker {
    fn parse(name: &str) -> Result<Checker, String> {
        [Checker::Builtin, Checker::Carcara, Checker::Both]
            .into_iter()
            .find(|c| c.name() == name)
            .ok_or_else(|| format!("expected --checker builtin|carcara|both, got {name}"))
    }

    fn name(self) -> &'static str {
        match self {
            Checker::Builtin => "builtin",
            Checker::Carcara => "carcara",
            Checker::Both => "both",
        }
    }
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

/// Rules are part of the checker configuration. Never read them from the bundle.
fn pinned_rules(digest: Option<&str>) -> Result<Option<&'static str>, String> {
    match digest {
        Some(d) if d != sha256_hex(LINEAR_RULES.as_bytes()) => {
            Err("unsupported rewrite rule digest".into())
        }
        Some(_) => Ok(Some(LINEAR_RULES)),
        None => Ok(None),
    }
}

/// `problem` and `proof` are the exact bytes covered by the manifest digests.
fn check_evidence(
    checker: Checker,
    dir: &Path,
    id: usize,
    rules: Option<&str>,
    problem: &[u8],
    proof: &[u8],
) -> Result<(), String> {
    if checker != Checker::Carcara {
        let text = |bytes| std::str::from_utf8(bytes).map_err(|e| e.to_string());
        let rules = pinned_rules(rules)?.unwrap_or_default();
        text(problem)
            .and_then(|problem| alethe::check(problem, text(proof)?, rules))
            .map_err(|e| format!("obligation {id}: built-in checker: {e}"))?;
    }
    if checker != Checker::Builtin {
        check_files(dir, id, rules)?;
    }
    Ok(())
}

fn check_files(dir: &Path, id: usize, rules: Option<&str>) -> Result<(), String> {
    let mut cmd = Command::new("carcara");
    cmd.current_dir(dir)
        .args(["check", &format!("{id}.alethe"), &format!("{id}.smt2")]);
    if let Some(rules) = pinned_rules(rules)? {
        const _: () = assert!(LINEAR_RULES.len() < 4096);
        let (input, mut writer) = std::io::pipe().map_err(|e| e.to_string())?;
        writer
            .write_all(rules.as_bytes())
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
    checker: Checker,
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
        check_evidence(
            checker,
            dir,
            id,
            manifest.rules_sha256.as_deref(),
            query.problem.as_bytes(),
            bytes.as_bytes(),
        )?;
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

fn source_digests(ws: &LoadedWorkspace) -> BTreeMap<String, String> {
    ws.files
        .iter()
        .map(|(name, (_, src, _))| (name.clone(), sha256_hex(src.as_bytes())))
        .collect()
}

fn check_source(path: &Path, manifest: &Manifest) -> Result<(), String> {
    let ws = checked_workspace(path)?;
    if ws.entry_module != manifest.module {
        return Err("entry module mismatch".into());
    }
    if source_digests(&ws) != manifest.sources {
        return Err("source digest set mismatch".into());
    }
    let (count, queries) = prove(&ws, &manifest.function, &manifest.property, true)?;
    if count != manifest.obligations.len() {
        return Err(format!(
            "obligation count mismatch: source generated {count}, manifest lists {}",
            manifest.obligations.len()
        ));
    }
    // Bind the entire ordered list before any checker runs. Replay also checks
    // the archived bytes against these same digests.
    for (id, (query, ob)) in queries.iter().zip(&manifest.obligations).enumerate() {
        if query.clause != ob.clause {
            return Err(format!("obligation {id}: source clause mismatch"));
        }
        if sha256_hex(query.problem.as_bytes()) != ob.problem_sha256 {
            return Err(format!("obligation {id}: source SMT problem mismatch"));
        }
    }
    Ok(())
}

fn replay(
    dir: &Path,
    digest: &str,
    checker: Checker,
    source: Option<&Path>,
) -> Result<Value, String> {
    let bytes = fs::read(dir.join("manifest.json")).map_err(|e| e.to_string())?;
    if sha256_hex(&bytes) != digest {
        return Err("manifest digest mismatch".into());
    }
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if m.format != FORMAT || m.obligations.is_empty() || m.sources.is_empty() {
        return Err("unsupported or empty evidence manifest".into());
    }
    if let Some(path) = source {
        check_source(path, &m)?;
    }
    for (id, ob) in m.obligations.iter().enumerate() {
        let read = |ext: &str, expected: &str| {
            let bytes = fs::read(dir.join(format!("{id}.{ext}"))).map_err(|e| e.to_string())?;
            if sha256_hex(&bytes) != expected {
                return Err(format!("digest mismatch for {id}.{ext}"));
            }
            Ok(bytes)
        };
        let problem = read("smt2", &ob.problem_sha256)?;
        let proof = read("alethe", &ob.proof_sha256)?;
        check_evidence(
            checker,
            dir,
            id,
            m.rules_sha256.as_deref(),
            &problem,
            &proof,
        )?;
    }
    let mut report = json!({"status":"VALID", "function":m.function, "property":m.property,
        "manifest_sha256":digest, "obligations":m.obligations.len(),
        "checker":checker.name()});
    if source.is_some() {
        report["source_checked"] = json!(true);
        report["module"] = json!(m.module);
        report["manifest_compiler"] = json!(m.compiler);
        report["replay_compiler"] = json!(env!("AXIOM_BUILD_ID"));
    }
    Ok(report)
}

fn checked_workspace(path: &Path) -> Result<LoadedWorkspace, String> {
    let ws = crate::workspace::load_workspace(path)?;
    let tier0 = crate::check::check_module(&ws.merged);
    if let Some(d) = tier0.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!("{}: {}", d.code, d.message));
    }
    if tier0.stopped || !tier0.holes.is_empty() {
        return Err("expected a complete, well-typed module".into());
    }
    Ok(ws)
}

fn prove(
    ws: &LoadedWorkspace,
    name: &str,
    property: &str,
    export: bool,
) -> Result<(usize, Vec<proof::Query>), String> {
    let ni = match property {
        "tier1" => false,
        "public_return_independence" => true,
        _ => return Err(format!("unsupported proof property: {property}")),
    };
    let (result, queries) = proof::run(&ws.merged, name, ni, export)?;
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
    if export && queries.len() != result.obligations_checked {
        return Err("incomplete list of proof obligations".into());
    }
    Ok((result.obligations_checked, queries))
}

pub(super) fn run(cmd: &str, path: &Path, args: &[String]) -> Result<Value, String> {
    let checker = flag_val(args, "--checker").map(|c| Checker::parse(&c));
    let checker = checker.transpose()?;
    if cmd == "replay-proof" {
        let digest = flag_val(args, "--digest").ok_or("missing --digest")?;
        let source = flag_val(args, "--source");
        return replay(
            path,
            &digest,
            checker.unwrap_or(Checker::Builtin),
            source.as_deref().map(Path::new),
        );
    }
    let dir = flag_val(args, "--alethe");
    if checker.is_some() && dir.is_none() {
        return Err("--checker needs --alethe".into());
    }
    // A new bundle gets an independent audit by default.
    let checker = checker.unwrap_or(Checker::Carcara);
    let ws = checked_workspace(path)?;
    if cmd == "captures" {
        return serde_json::to_value(crate::check::capture_report(&ws.merged))
            .map_err(|e| e.to_string());
    }
    let name = &*flag_val(args, "--fn").ok_or("missing --fn")?;
    let property = if args.iter().any(|a| a == "--noninterference") {
        "public_return_independence"
    } else {
        "tier1"
    };
    let (count, queries) = prove(&ws, name, property, dir.is_some())?;
    let mut report = json!({"function":name,"property":property,"status":"PROVEN",
        "obligations":count});
    if let Some(dir) = dir {
        let manifest = Manifest {
            format: FORMAT.into(),
            compiler: env!("AXIOM_BUILD_ID").into(),
            sources: source_digests(&ws),
            module: ws.entry_module,
            function: name.into(),
            property: property.into(),
            cvc5: version("cvc5")?,
            carcara: match checker {
                Checker::Builtin => None,
                _ => Some(version("carcara")?),
            },
            rules_sha256: Some(sha256_hex(LINEAR_RULES.as_bytes())),
            obligations: vec![],
        };
        let digest = write_bundle(Path::new(&dir), manifest, queries, checker)?;
        report["manifest_sha256"] = json!(digest);
        report["alethe"] = json!("VALID");
        report["checker"] = json!(checker.name());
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
            let query = format!(
                "(set-logic QF_LIA)\n(declare-const x Int)\n(declare-const y Int)\n(declare-const p Bool)\n(assert (not {conclusion}))\n(check-sat)\n"
            );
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
