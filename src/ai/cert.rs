//! Axiom v1.8 Proof-Carrying Native Binaries (`--cert` / `axiom verify-bin`)
//! and Autonomous AI Verification Loop (`axiom verify-loop` / MCP `axiom_verify_loop`).
//!
//! AXCERT02 authenticates signed claims with a caller-pinned Ed25519 public key.
//! Legacy AXCERT01 carries an unsigned checksum only. See docs/certificates.md.
//!
//! Autonomous AI Verification Loop runs Auto-Fix, Spec Synth, Tier 0 Safety, Multi-Core Z3 Proofs,
//! Embedded Tests, In-Process `--jit` Concolic Fuzzing, AI Performance Oracle, and Proof
//! Certificate Metadata in a single closed-loop call.

use crate::acp::FullCheckReport;
use crate::ai::evidence::{error_count, fuzz_executed, run_tests, TestRun};
use crate::ai::program::Program;
use crate::ast::{Item, Module};
use crate::autofix::auto_fix;
use crate::fuzzer::{fuzz_module, FuzzStatus};
use crate::json;
use crate::oracle::explain_module_perf;
use crate::sha256::sha256_hex;
use crate::smt::VerifyStatus;
use crate::synth::synth;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

const SIGNED_MAGIC: &[u8; 8] = b"AXCERT02";

fn signature_message(json: &[u8]) -> Vec<u8> {
    [b"Axiom AXCERT02\0".as_slice(), json].concat()
}

pub const AXIOM_CERT_MAGIC: &[u8; 8] = b"AXCERT01";

// ============================================================================
// 1. Proof-Carrying Native Binary Certificate
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCertificate {
    pub version: String,
    pub module: String,
    pub target: String,
    pub binary_sha256: String,
    pub binary_bytes: usize,
    pub csg_merkle_root: String,
    pub tier0_clean: bool,
    pub zero_data_race: bool,
    pub zero_arena_escape: bool,
    pub capabilities_allowed: Vec<String>,
    pub z3_proven_fns: Vec<String>,
    pub obligations_proven: usize,
    pub obligations_checked: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier1_results: Option<Vec<(String, String)>>,
    pub cert_sha256: String,
}

#[derive(Debug, Clone)]
pub struct CertVerifyReport {
    pub valid: bool,
    pub status: String, // "VALID" | "NO_CERTIFICATE" | "CORRUPT_TRAILER" | "BINARY_TAMPERED" | "CERT_TAMPERED"
    pub binary_path: String,
    pub verify_us: u128,
    pub actual_binary_sha256: String,
    pub certificate: Option<ProofCertificate>,
    pub error: Option<String>,
}

pub fn compute_csg_merkle_root(report: &FullCheckReport) -> String {
    let mut material = String::new();
    for (name, node) in &report.csg.nodes {
        material.push_str(name);
        material.push(':');
        material.push_str(&node.kind);
        material.push(':');
        material.push_str(&node.hash);
        material.push('\n');
    }
    sha256_hex(material.as_bytes())
}

pub fn collect_module_capabilities(module: &Module) -> Vec<String> {
    let mut caps = BTreeSet::new();
    for item in &module.items {
        if let Item::Fn(f) = item {
            for u in &f.uses {
                caps.insert(u.clone());
            }
        }
    }
    caps.into_iter().collect()
}

fn canonical_cert_signing_payload(c: &ProofCertificate) -> String {
    if c.tier1_results.is_some() {
        let mut payload = c.clone();
        payload.cert_sha256.clear();
        return cert_to_json(&payload);
    }
    // Legacy AXCERT01 checksums used this field order.
    format!(
        "v={}|mod={}|tgt={}|bin={}|len={}|merkle={}|t0={}|zdr={}|zae={}|caps={}|z3={}|op={}|oc={}",
        c.version,
        c.module,
        c.target,
        c.binary_sha256,
        c.binary_bytes,
        c.csg_merkle_root,
        c.tier0_clean,
        c.zero_data_race,
        c.zero_arena_escape,
        c.capabilities_allowed.join(","),
        c.z3_proven_fns.join(","),
        c.obligations_proven,
        c.obligations_checked
    )
}

pub fn build_proof_certificate(
    module: &Module,
    report: &FullCheckReport,
    target: &str,
    raw_bin: &[u8],
) -> ProofCertificate {
    let mut z3_proven_fns: Vec<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    z3_proven_fns.sort();
    z3_proven_fns.dedup();

    let obligations_proven: usize = report.tier1.iter().map(|v| v.obligations_proven).sum();
    let obligations_checked: usize = report.tier1.iter().map(|v| v.obligations_checked).sum();
    let tier0_clean = !report.tier0.has_errors();

    let mut cert = ProofCertificate {
        version: env!("CARGO_PKG_VERSION").into(),
        module: module.name.clone(),
        target: target.into(),
        binary_sha256: sha256_hex(raw_bin),
        binary_bytes: raw_bin.len(),
        csg_merkle_root: compute_csg_merkle_root(report),
        tier0_clean,
        zero_data_race: tier0_clean,
        zero_arena_escape: tier0_clean,
        capabilities_allowed: collect_module_capabilities(module),
        z3_proven_fns,
        obligations_proven,
        obligations_checked,
        tier1_results: Some(
            report
                .tier1
                .iter()
                .map(|v| (v.fn_name.clone(), v.status.as_str().into()))
                .collect(),
        ),
        cert_sha256: String::new(),
    };
    cert.cert_sha256 = sha256_hex(canonical_cert_signing_payload(&cert).as_bytes());
    cert
}

pub fn cert_to_json(c: &ProofCertificate) -> String {
    serde_json::to_string(c).expect("certificate contains only JSON-compatible fields")
}

fn strip_existing_cert_prefix(bytes: &[u8]) -> &[u8] {
    if bytes.len() >= 16 && (bytes.ends_with(AXIOM_CERT_MAGIC) || bytes.ends_with(SIGNED_MAGIC)) {
        let len_bytes: [u8; 8] = bytes[bytes.len() - 16..bytes.len() - 8]
            .try_into()
            .unwrap_or([0; 8]);
        let clen = usize::try_from(u64::from_le_bytes(len_bytes)).unwrap_or(usize::MAX);
        if clen <= bytes.len().saturating_sub(16) {
            return &bytes[..bytes.len() - 16 - clen];
        }
    }
    bytes
}

/// Embed an unsigned AXCERT01 integrity record into a compiled native binary.
pub fn embed_proof_certificate(
    bin_path: &Path,
    module: &Module,
    report: &FullCheckReport,
    target: &str,
) -> Result<ProofCertificate, String> {
    embed_with_key(bin_path, module, report, target, None)
}

pub fn embed_with_key(
    bin_path: &Path,
    module: &Module,
    report: &FullCheckReport,
    target: &str,
    key: Option<&SigningKey>,
) -> Result<ProofCertificate, String> {
    let existing = fs::read(bin_path)
        .map_err(|e| format!("failed reading binary `{}`: {}", bin_path.display(), e))?;
    let raw_bin = strip_existing_cert_prefix(&existing);
    let mut cert = build_proof_certificate(module, report, target, raw_bin);
    if key.is_none() {
        // AXCERT01 readers expect the original field set and checksum order.
        cert.tier1_results = None;
        cert.cert_sha256 = sha256_hex(canonical_cert_signing_payload(&cert).as_bytes());
    }
    let cert_json = cert_to_json(&cert);
    let cert_bytes = cert_json.as_bytes();

    let mut out = Vec::with_capacity(raw_bin.len() + cert_bytes.len() + 16);
    out.extend_from_slice(raw_bin);
    out.extend_from_slice(cert_bytes);
    let magic = if let Some(key) = key {
        out.extend_from_slice(&key.sign(&signature_message(cert_bytes)).to_bytes());
        SIGNED_MAGIC
    } else {
        AXIOM_CERT_MAGIC
    };
    out.extend_from_slice(&((out.len() - raw_bin.len()) as u64).to_le_bytes());
    out.extend_from_slice(magic);

    fs::write(bin_path, &out).map_err(|e| {
        format!(
            "failed writing certified binary `{}`: {}",
            bin_path.display(),
            e
        )
    })?;
    Ok(cert)
}

/// Only checks consistency. A keyless report can never be valid.
pub fn verify_proof_binary(bin_path: &Path) -> Result<CertVerifyReport, String> {
    verify_with_key(bin_path, None)
}

pub fn verify_with_key(
    bin_path: &Path,
    key: Option<&VerifyingKey>,
) -> Result<CertVerifyReport, String> {
    let t0 = Instant::now();
    let bytes = fs::read(bin_path)
        .map_err(|e| format!("failed reading binary `{}`: {}", bin_path.display(), e))?;
    let path_str = bin_path.display().to_string();

    let signed = bytes.ends_with(SIGNED_MAGIC);
    if bytes.len() < 16 || (!signed && !bytes.ends_with(AXIOM_CERT_MAGIC)) {
        return Ok(CertVerifyReport {
            valid: false,
            status: "NO_CERTIFICATE".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: sha256_hex(&bytes),
            certificate: None,
            error: Some(
                "binary does not contain an embedded Axiom Proof Certificate (build with `--cert`)"
                    .into(),
            ),
        });
    }

    let len_bytes: [u8; 8] = bytes[bytes.len() - 16..bytes.len() - 8]
        .try_into()
        .unwrap_or([0; 8]);
    let clen = usize::try_from(u64::from_le_bytes(len_bytes)).unwrap_or(usize::MAX);
    let sig_len = if signed { 64 } else { 0 };
    if clen <= sig_len || clen > bytes.len() - 16 {
        return Ok(CertVerifyReport {
            valid: false,
            status: "CORRUPT_TRAILER".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: sha256_hex(&bytes),
            certificate: None,
            error: Some(format!(
                "corrupt certificate trailer length ({} bytes)",
                clen
            )),
        });
    }

    let prefix_len = bytes.len() - 16 - clen;
    let raw_prefix = &bytes[..prefix_len];
    let (cert_slice, sig) = bytes[prefix_len..bytes.len() - 16].split_at(clen - sig_len);
    let actual_bin_sha = sha256_hex(raw_prefix);

    let Ok(cert) = serde_json::from_slice::<ProofCertificate>(cert_slice) else {
        return Ok(CertVerifyReport {
            valid: false,
            status: "CORRUPT_TRAILER".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: actual_bin_sha,
            certificate: None,
            error: Some("failed to parse embedded Axiom Proof Certificate JSON".into()),
        });
    };

    if actual_bin_sha != cert.binary_sha256 || raw_prefix.len() != cert.binary_bytes {
        return Ok(CertVerifyReport {
            valid: false,
            status: "BINARY_TAMPERED".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: actual_bin_sha,
            certificate: Some(cert),
            error: Some(
                "executable bytes SHA-256 mismatch — native binary was modified after proof certification!"
                    .into(),
            ),
        });
    }

    let expected_cert_sha = sha256_hex(canonical_cert_signing_payload(&cert).as_bytes());
    if expected_cert_sha != cert.cert_sha256 {
        return Ok(CertVerifyReport {
            valid: false,
            status: "CERT_TAMPERED".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: actual_bin_sha,
            certificate: Some(cert),
            error: Some(
                "certificate seal SHA-256 mismatch — embedded proof claims were tampered with!"
                    .into(),
            ),
        });
    }

    if !cert.tier0_clean {
        return Ok(CertVerifyReport {
            valid: false,
            status: "TIER0_UNCLEAN".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: actual_bin_sha,
            certificate: Some(cert),
            error: Some("certificate indicates Tier 0 safety errors were present".into()),
        });
    }

    let (status, error) = match key {
        None => (
            "INTEGRITY_ONLY",
            Some("untrusted: no trusted public key supplied"),
        ),
        Some(_) if !signed => ("UNSIGNED", Some("AXCERT01 has no Ed25519 signature")),
        Some(key) => {
            let signature = Signature::from_bytes(sig.try_into().expect("64-byte signature"));
            if key
                .verify_strict(&signature_message(cert_slice), &signature)
                .is_ok()
            {
                ("VALID", None)
            } else {
                (
                    "INVALID_SIGNATURE",
                    Some("Ed25519 signature did not verify with the trusted key"),
                )
            }
        }
    };
    Ok(CertVerifyReport {
        valid: error.is_none(),
        status: status.into(),
        binary_path: path_str,
        verify_us: t0.elapsed().as_micros(),
        actual_binary_sha256: actual_bin_sha,
        certificate: Some(cert),
        error: error.map(String::from),
    })
}

pub fn render_cert_verify_json(rep: &CertVerifyReport) -> String {
    let cert_field = rep
        .certificate
        .as_ref()
        .map(cert_to_json)
        .unwrap_or_else(|| "null".into());
    let err_field = rep
        .error
        .as_deref()
        .map(json::esc)
        .unwrap_or_else(|| "null".into());
    format!(
        "{{\n  \"valid\": {},\n  \"status\": {},\n  \"binary_path\": {},\n  \"verify_us\": {},\n  \"actual_binary_sha256\": {},\n  \"error\": {},\n  \"certificate\": {}\n}}",
        rep.valid,
        json::esc(&rep.status),
        json::esc(&rep.binary_path),
        rep.verify_us,
        json::esc(&rep.actual_binary_sha256),
        err_field,
        cert_field
    )
}

pub fn render_cert_verify_human(rep: &CertVerifyReport) -> String {
    let mut out = format!(
        "=== Axiom Proof-Carrying Binary Verification (`{}`) ===\n",
        rep.binary_path
    );
    if rep.valid || rep.status == "INTEGRITY_ONLY" {
        let c = rep.certificate.as_ref().unwrap();
        out.push_str(&format!(
            "  {} (checked in {:.3} ms | target=`{}` | module=`{}` | Axiom v{})\n",
            if rep.valid {
                "VALID Ed25519 signature"
            } else {
                "INTEGRITY_ONLY (untrusted claims)"
            },
            rep.verify_us as f64 / 1000.0,
            c.target,
            c.module,
            c.version
        ));
        out.push_str(&format!(
            "  Binary SHA-256:   {} ({} bytes)\n",
            c.binary_sha256, c.binary_bytes
        ));
        out.push_str(&format!("  CSG Merkle Root:  {}\n", c.csg_merkle_root));
        out.push_str(&format!("  Cert Seal SHA256: {}\n", c.cert_sha256));
        out.push_str(&format!(
            "  Tier 0 claims:    Tier0={} | ZeroDataRace={} | ZeroArenaEscape={}\n",
            c.tier0_clean, c.zero_data_race, c.zero_arena_escape
        ));
        out.push_str(&format!(
            "  Capabilities:     [{}]\n",
            c.capabilities_allowed.join(", ")
        ));
        out.push_str(&format!(
            "  Z3 Proven Fns:    [{}] ({}/{} obligations)\n",
            c.z3_proven_fns.join(", "),
            c.obligations_proven,
            c.obligations_checked
        ));
        out.push_str("  Tier 1 coverage (signature authenticates claims only):\n");
        if let Some(results) = &c.tier1_results {
            if results.is_empty() {
                out.push_str("    no Tier 1 results\n");
            }
            for (name, status) in results {
                out.push_str(&format!("    {name}: {status}\n"));
            }
        } else {
            out.push_str("    unavailable (legacy certificate)\n");
        }
    } else {
        out.push_str(&format!(
            "  ✗ INVALID [{}] (checked in {:.3} ms)\n",
            rep.status,
            rep.verify_us as f64 / 1000.0
        ));
        if let Some(ref e) = rep.error {
            out.push_str(&format!("  Reason: {}\n", e));
        }
        out.push_str(&format!(
            "  Actual Binary SHA-256: {}\n",
            rep.actual_binary_sha256
        ));
        if let Some(ref c) = rep.certificate {
            out.push_str(&format!("  Claimed Binary SHA-256: {}\n", c.binary_sha256));
        }
    }
    out
}

// ============================================================================
// 2. Autonomous AI Verification Loop (`axiom verify-loop` / MCP `axiom_verify_loop`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct VerifyLoopReport {
    pub module_name: String,
    /// Nothing failed, and a proof or a test shows something.
    pub passed: bool,
    pub failed: bool,
    pub final_source: String,
    pub phases: Vec<String>,
    pub fixes_applied: Vec<String>,
    pub synth_applied: Vec<String>,
    pub tier0_errors: usize,
    pub z3_proven_fns: Vec<String>,
    pub z3_failed_fns: Vec<String>,
    pub tests_passed: usize,
    pub tests_total: usize,
    /// The fuzzer ran at least one function, and every one of them passed.
    pub fuzz_passed: bool,
    pub fuzz_total_execs: u64,
    pub fuzz_failures: usize,
    pub perf_optimizations: usize,
    pub csg_merkle_root: String,
    pub capabilities_allowed: Vec<String>,
    pub total_ms: u128,
}

/// `src` is the text of a file that imports nothing but the standard library.
pub fn run_verify_loop(src: &str, fuzz_iters: u64) -> Result<VerifyLoopReport, String> {
    verify_loop(&Program::alone(), src, fuzz_iters)
}

/// `run_verify_loop` for the text `src` of the file of `program`.
pub fn verify_loop(
    program: &Program,
    src: &str,
    fuzz_iters: u64,
) -> Result<VerifyLoopReport, String> {
    let t0 = Instant::now();
    let mut phases = Vec::new();
    let mut cur_src = src.to_string();
    let mut fixes_applied = Vec::new();
    let mut synth_applied = Vec::new();

    // Phase 1: Auto-Fix (cross-language syntax normalization, effect/failure repair, CEGIS)
    match auto_fix(program, &cur_src) {
        Ok(fix_rep) => {
            if !fix_rep.applied_fixes.is_empty() {
                fixes_applied = fix_rep.applied_fixes;
                cur_src = fix_rep.fixed_source;
                phases.push(format!(
                    "auto_fix: applied {} repair(s)",
                    fixes_applied.len()
                ));
            } else {
                phases.push("auto_fix: source already clean".into());
            }
        }
        Err(e) => {
            phases.push(format!("auto_fix: skipped ({})", e));
        }
    }

    // Phase 2: Spec-Driven Whole-Module Synthesis if any typed holes remain
    if cur_src.contains('?') {
        if let Ok(probe) = program.load(&cur_src) {
            let chk_probe = crate::check::check_module(probe.whole());
            if !chk_probe.holes.is_empty() {
                if let Ok(srep) = synth(program, &cur_src) {
                    if !srep.synthesized_fns.is_empty() {
                        synth_applied = srep.synthesized_fns;
                        cur_src = srep.synthesized_source;
                        phases.push(format!(
                            "spec_synth: synthesized {} fn(s) {:?}",
                            synth_applied.len(),
                            synth_applied
                        ));
                    }
                }
            }
        }
    }

    // Phase 3: Full Tier 0 Safety + Multi-Core Z3 Formal Verification
    let loaded = program.load(&cur_src)?;
    let module = loaded.whole();
    let report = loaded.analyze();
    let tier0_errors = error_count(&report);
    let z3_proven_fns: Vec<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    let z3_failed_fns: Vec<String> = report
        .tier1
        .iter()
        .filter(|v| v.status.blocks_codegen())
        .map(|v| v.fn_name.clone())
        .collect();
    phases.push(format!(
        "tier0_z3: tier0_errors={}, z3_proven={}, z3_failed={}",
        tier0_errors,
        z3_proven_fns.len(),
        z3_failed_fns.len()
    ));

    // Phase 4: Embedded `test "..."` execution
    let tests = if tier0_errors == 0 {
        let tests = run_tests(module);
        phases.push(tests.summary());
        phases.extend(tests.failures.iter().cloned());
        tests
    } else {
        phases.push("tests: skipped".into());
        TestRun::default()
    };

    // Phase 5: In-process `--jit` Concolic Fuzzer on all contract-bearing functions
    let mut fuzz_passed = false;
    let mut fuzz_refutes = false;
    let mut fuzz_total_execs = 0;
    let mut fuzz_failures = 0;
    if tier0_errors == 0 && z3_failed_fns.is_empty() && fuzz_iters > 0 {
        let frep = fuzz_module(module, None, fuzz_iters);
        fuzz_failures = frep.with_status(FuzzStatus::Failed).count();
        fuzz_total_execs = fuzz_executed(&frep);
        if frep.functions.is_empty() {
            phases.push("concolic_fuzz: nothing to check, no function has an `ensures`".into());
        } else {
            phases.push(format!(
                "concolic_fuzz: {fuzz_total_execs} execs across {} fn(s), {fuzz_failures} failure(s)",
                frep.functions.len()
            ));
        }
        for f in frep.with_status(FuzzStatus::Inconclusive) {
            let reason = f.reason.as_deref().unwrap_or_default();
            phases.push(format!(
                "concolic_fuzz: `{}` INCONCLUSIVE: {reason}",
                f.fn_name
            ));
        }
        fuzz_passed = frep.all_passed;
        fuzz_refutes = frep.found_bug() || !frep.unchecked(&report.tier1).is_empty();
    } else {
        phases.push("concolic_fuzz: skipped".into());
    }

    // Phase 6: AI Performance Oracle
    let perf = explain_module_perf(module);
    let perf_optimizations: usize = perf
        .functions
        .iter()
        .map(|f| f.optimizations_fired.len())
        .sum();
    phases.push(format!(
        "perf_oracle: {} optimization(s) fired across {} fn(s)",
        perf_optimizations,
        perf.functions.len()
    ));

    // Phase 7: Proof-Carrying Certificate Metadata
    let csg_merkle_root = compute_csg_merkle_root(&report);
    let capabilities_allowed = collect_module_capabilities(module);
    let evidence = loaded.has_own_proof(&report) || loaded.has_own_test(&tests);
    let failed = tier0_errors > 0
        || !report.tier0.holes.is_empty()
        || !z3_failed_fns.is_empty()
        || !tests.failures.is_empty()
        || fuzz_refutes;

    Ok(VerifyLoopReport {
        module_name: module.name.clone(),
        passed: evidence && !failed,
        failed,
        final_source: cur_src,
        phases,
        fixes_applied,
        synth_applied,
        tier0_errors,
        z3_proven_fns,
        z3_failed_fns,
        tests_passed: tests.passed.len(),
        tests_total: tests.total,
        fuzz_passed,
        fuzz_total_execs,
        fuzz_failures,
        perf_optimizations,
        csg_merkle_root,
        capabilities_allowed,
        total_ms: t0.elapsed().as_millis(),
    })
}

pub fn render_verify_loop_json(rep: &VerifyLoopReport) -> String {
    format!(
        "{{\n  \"module\": {},\n  \"passed\": {},\n  \"total_ms\": {},\n  \"tier0_errors\": {},\n  \"z3_proven_fns\": {},\n  \"z3_failed_fns\": {},\n  \"tests_passed\": {},\n  \"tests_total\": {},\n  \"fuzz_passed\": {},\n  \"fuzz_total_execs\": {},\n  \"fuzz_failures\": {},\n  \"perf_optimizations\": {},\n  \"csg_merkle_root\": {},\n  \"capabilities_allowed\": {},\n  \"fixes_applied\": {},\n  \"synth_applied\": {},\n  \"phases\": {},\n  \"final_source\": {}\n}}",
        json::esc(&rep.module_name),
        rep.passed,
        rep.total_ms,
        rep.tier0_errors,
        json::str_array(&rep.z3_proven_fns),
        json::str_array(&rep.z3_failed_fns),
        rep.tests_passed,
        rep.tests_total,
        rep.fuzz_passed,
        rep.fuzz_total_execs,
        rep.fuzz_failures,
        rep.perf_optimizations,
        json::esc(&rep.csg_merkle_root),
        json::str_array(&rep.capabilities_allowed),
        json::str_array(&rep.fixes_applied),
        json::str_array(&rep.synth_applied),
        json::str_array(&rep.phases),
        json::esc(&rep.final_source)
    )
}

pub fn render_verify_loop_human(rep: &VerifyLoopReport) -> String {
    let mut out = format!(
        "=== Axiom Autonomous AI Verification Loop: module `{}` ({} ms) ===\n",
        rep.module_name, rep.total_ms
    );
    out.push_str(&format!(
        "  Verdict:       {}\n",
        if rep.passed {
            "✓ ALL VERIFIED & PROOF-READY"
        } else if !rep.failed {
            "○ NOTHING VERIFIED: no function has a proof and no test checks anything"
        } else {
            "✗ VERIFICATION FAILED"
        }
    ));
    for p in &rep.phases {
        out.push_str(&format!("  • {}\n", p));
    }
    out.push_str(&format!("  CSG Merkle:    {}\n", rep.csg_merkle_root));
    out.push_str(&format!(
        "  Capabilities:  [{}]\n",
        rep.capabilities_allowed.join(", ")
    ));
    out
}
