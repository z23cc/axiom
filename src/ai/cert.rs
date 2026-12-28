//! Axiom v1.8 Proof-Carrying Native Binaries (`--cert` / `axiom verify-bin`)
//! and Autonomous AI Verification Loop (`axiom verify-loop` / MCP `axiom_verify_loop`).
//!
//! Proof-Carrying Native Binaries embed a tamper-evident, SHA-256-sealed Proof Certificate at the
//! tail of any Mach-O or ELF64 executable (`[bin][cert_json][cert_len: u64 LE]["AXCERT01"]`)
//! without invalidating Apple Silicon `LC_CODE_SIGNATURE` or Linux `PT_LOAD` segments.
//!
//! Autonomous AI Verification Loop runs Auto-Fix, Spec Synth, Tier 0 Safety, Multi-Core Z3 Proofs,
//! Embedded Tests, In-Process `--jit` Concolic Fuzzing, AI Performance Oracle, and Proof
//! Certificate Metadata in a single closed-loop call.

use crate::acp::{self, FullCheckReport};
use crate::ast::{Item, Module};
use crate::autofix::auto_fix_source;
use crate::fuzzer::fuzz_module;
use crate::json;
use crate::oracle::explain_module_perf;
use crate::parser::parse_module;
use crate::runtime::Interpreter;
use crate::sha256::sha256_hex;
use crate::smt::VerifyStatus;
use crate::synth::synth_from_spec;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

pub const AXIOM_CERT_MAGIC: &[u8; 8] = b"AXCERT01";

// ============================================================================
// 1. Proof-Carrying Native Binary Certificate
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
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
        version: "3.1.0".into(),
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
        cert_sha256: String::new(),
    };
    cert.cert_sha256 = sha256_hex(canonical_cert_signing_payload(&cert).as_bytes());
    cert
}

pub fn cert_to_json(c: &ProofCertificate) -> String {
    format!(
        "{{\"version\":{},\"module\":{},\"target\":{},\"binary_sha256\":{},\"binary_bytes\":{},\"csg_merkle_root\":{},\"tier0_clean\":{},\"zero_data_race\":{},\"zero_arena_escape\":{},\"capabilities_allowed\":{},\"z3_proven_fns\":{},\"obligations_proven\":{},\"obligations_checked\":{},\"cert_sha256\":{}}}",
        json::esc(&c.version),
        json::esc(&c.module),
        json::esc(&c.target),
        json::esc(&c.binary_sha256),
        c.binary_bytes,
        json::esc(&c.csg_merkle_root),
        c.tier0_clean,
        c.zero_data_race,
        c.zero_arena_escape,
        json::str_array(&c.capabilities_allowed),
        json::str_array(&c.z3_proven_fns),
        c.obligations_proven,
        c.obligations_checked,
        json::esc(&c.cert_sha256)
    )
}

fn strip_existing_cert_prefix(bytes: &[u8]) -> &[u8] {
    if bytes.len() >= 16 && &bytes[bytes.len() - 8..] == AXIOM_CERT_MAGIC {
        let len_bytes: [u8; 8] = bytes[bytes.len() - 16..bytes.len() - 8]
            .try_into()
            .unwrap_or([0; 8]);
        let clen = u64::from_le_bytes(len_bytes) as usize;
        if clen <= bytes.len().saturating_sub(16) {
            return &bytes[..bytes.len() - 16 - clen];
        }
    }
    bytes
}

/// Embed a tamper-evident SHA-256 Proof Certificate into a compiled native binary.
pub fn embed_proof_certificate(
    bin_path: &Path,
    module: &Module,
    report: &FullCheckReport,
    target: &str,
) -> Result<ProofCertificate, String> {
    let existing = fs::read(bin_path)
        .map_err(|e| format!("failed reading binary `{}`: {}", bin_path.display(), e))?;
    let raw_bin = strip_existing_cert_prefix(&existing);
    let cert = build_proof_certificate(module, report, target, raw_bin);
    let cert_json = cert_to_json(&cert);
    let cert_bytes = cert_json.as_bytes();

    let mut out = Vec::with_capacity(raw_bin.len() + cert_bytes.len() + 16);
    out.extend_from_slice(raw_bin);
    out.extend_from_slice(cert_bytes);
    out.extend_from_slice(&(cert_bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(AXIOM_CERT_MAGIC);

    fs::write(bin_path, &out).map_err(|e| {
        format!(
            "failed writing certified binary `{}`: {}",
            bin_path.display(),
            e
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(bin_path, fs::Permissions::from_mode(0o755));
    }
    Ok(cert)
}

/// Verify a Proof-Carrying Native Binary offline in < 1 ms (zero source files required!).
pub fn verify_proof_binary(bin_path: &Path) -> Result<CertVerifyReport, String> {
    let t0 = Instant::now();
    let bytes = fs::read(bin_path)
        .map_err(|e| format!("failed reading binary `{}`: {}", bin_path.display(), e))?;
    let path_str = bin_path.display().to_string();

    if bytes.len() < 16 || &bytes[bytes.len() - 8..] != AXIOM_CERT_MAGIC {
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
    let clen = u64::from_le_bytes(len_bytes) as usize;
    if clen == 0 || clen > bytes.len() - 16 {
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
    let cert_slice = &bytes[prefix_len..bytes.len() - 16];
    let actual_bin_sha = sha256_hex(raw_prefix);

    let Ok(cert_text) = std::str::from_utf8(cert_slice) else {
        return Ok(CertVerifyReport {
            valid: false,
            status: "CORRUPT_TRAILER".into(),
            binary_path: path_str,
            verify_us: t0.elapsed().as_micros(),
            actual_binary_sha256: actual_bin_sha,
            certificate: None,
            error: Some("certificate payload is not valid UTF-8".into()),
        });
    };

    let Some(cert) = parse_cert_json(cert_text) else {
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

    Ok(CertVerifyReport {
        valid: true,
        status: "VALID".into(),
        binary_path: path_str,
        verify_us: t0.elapsed().as_micros(),
        actual_binary_sha256: actual_bin_sha,
        certificate: Some(cert),
        error: None,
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
    if rep.valid {
        let c = rep.certificate.as_ref().unwrap();
        out.push_str(&format!(
            "  ✓ VALID (verified in {:.3} ms | target=`{}` | module=`{}` | Axiom v{})\n",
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
            "  Safety Proofs:    Tier0={} | ZeroDataRace={} | ZeroArenaEscape={}\n",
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
    pub passed: bool,
    pub final_source: String,
    pub phases: Vec<String>,
    pub fixes_applied: Vec<String>,
    pub synth_applied: Vec<String>,
    pub tier0_errors: usize,
    pub z3_proven_fns: Vec<String>,
    pub z3_failed_fns: Vec<String>,
    pub tests_passed: usize,
    pub tests_total: usize,
    pub fuzz_passed: bool,
    pub fuzz_total_execs: u64,
    pub fuzz_failures: usize,
    pub perf_optimizations: usize,
    pub csg_merkle_root: String,
    pub capabilities_allowed: Vec<String>,
    pub total_ms: u128,
}

pub fn run_verify_loop(src: &str, fuzz_iters: u64) -> Result<VerifyLoopReport, String> {
    let t0 = Instant::now();
    let mut phases = Vec::new();
    let mut cur_src = src.to_string();
    let mut fixes_applied = Vec::new();
    let mut synth_applied = Vec::new();

    // Phase 1: Auto-Fix (cross-language syntax normalization, effect/failure repair, CEGIS)
    match auto_fix_source(&cur_src) {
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
        if let Ok(m_probe) = parse_module(&cur_src) {
            let chk_probe = crate::check::check_module(&m_probe);
            if !chk_probe.holes.is_empty() {
                if let Ok(srep) = synth_from_spec(&cur_src) {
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
    let module = parse_module(&cur_src).map_err(|e| {
        format!(
            "verify-loop parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    let report = acp::analyze_module(&module);
    let tier0_errors = report.tier0.diagnostics.len();
    let z3_proven_fns: Vec<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    let z3_failed_fns: Vec<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::ProofFailed)
        .map(|v| v.fn_name.clone())
        .collect();
    phases.push(format!(
        "tier0_z3: tier0_errors={}, z3_proven={}, z3_failed={}",
        tier0_errors,
        z3_proven_fns.len(),
        z3_failed_fns.len()
    ));

    // Phase 4: Embedded `test "..."` execution
    let mut tests_passed = 0usize;
    let mut tests_total = 0usize;
    if tier0_errors == 0 {
        for item in &module.items {
            if let Item::Test(t) = item {
                tests_total += 1;
                let mut interp = Interpreter::new(&module, 0xA10_7E57);
                if interp.run_test(t).is_ok() {
                    tests_passed += 1;
                }
            }
        }
    }
    phases.push(format!("tests: {}/{} passed", tests_passed, tests_total));

    // Phase 5: In-process `--jit` Concolic Fuzzer on all contract-bearing functions
    let (fuzz_passed, fuzz_total_execs, fuzz_failures) =
        if tier0_errors == 0 && z3_failed_fns.is_empty() && fuzz_iters > 0 {
            let frep = fuzz_module(&module, None, fuzz_iters);
            let fails = frep
                .functions
                .iter()
                .filter(|f| f.finding.is_some())
                .count();
            phases.push(format!(
                "concolic_fuzz: {} execs across {} fn(s), {} failure(s)",
                frep.total_iterations,
                frep.functions.len(),
                fails
            ));
            (frep.all_passed, frep.total_iterations, fails)
        } else {
            phases.push("concolic_fuzz: skipped".into());
            (tier0_errors == 0 && z3_failed_fns.is_empty(), 0, 0)
        };

    // Phase 6: AI Performance Oracle
    let perf = explain_module_perf(&module);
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
    let capabilities_allowed = collect_module_capabilities(&module);
    let passed =
        tier0_errors == 0 && z3_failed_fns.is_empty() && tests_passed == tests_total && fuzz_passed;

    Ok(VerifyLoopReport {
        module_name: module.name,
        passed,
        final_source: cur_src,
        phases,
        fixes_applied,
        synth_applied,
        tier0_errors,
        z3_proven_fns,
        z3_failed_fns,
        tests_passed,
        tests_total,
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

// ============================================================================
// Zero-dependency Canonical JSON Parsing Helpers for ProofCertificate
// ============================================================================

fn json_str_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\":", key);
    let idx = raw.find(&needle)?;
    let after = raw[idx + needle.len()..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = after[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                o => out.push(o),
            },
            o => out.push(o),
        }
    }
    None
}

fn json_bool_field(raw: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{}\":", key);
    let idx = raw.find(&needle)?;
    let after = raw[idx + needle.len()..].trim_start();
    if after.starts_with("true") {
        Some(true)
    } else if after.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_usize_field(raw: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{}\":", key);
    let idx = raw.find(&needle)?;
    let after = raw[idx + needle.len()..].trim_start();
    let end = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    after[..end].parse::<usize>().ok()
}

fn json_str_array_field(raw: &str, key: &str) -> Option<Vec<String>> {
    let needle = format!("\"{}\":", key);
    let idx = raw.find(&needle)?;
    let after = raw[idx + needle.len()..].trim_start();
    if !after.starts_with('[') {
        return None;
    }
    let mut out = Vec::new();
    let mut chars = after[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            ']' => return Some(out),
            '"' => {
                let mut s = String::new();
                while let Some(sc) = chars.next() {
                    match sc {
                        '"' => break,
                        '\\' => {
                            if let Some(e) = chars.next() {
                                s.push(e);
                            }
                        }
                        o => s.push(o),
                    }
                }
                out.push(s);
            }
            _ => {}
        }
    }
    None
}

fn parse_cert_json(raw: &str) -> Option<ProofCertificate> {
    Some(ProofCertificate {
        version: json_str_field(raw, "version")?,
        module: json_str_field(raw, "module")?,
        target: json_str_field(raw, "target")?,
        binary_sha256: json_str_field(raw, "binary_sha256")?,
        binary_bytes: json_usize_field(raw, "binary_bytes")?,
        csg_merkle_root: json_str_field(raw, "csg_merkle_root")?,
        tier0_clean: json_bool_field(raw, "tier0_clean")?,
        zero_data_race: json_bool_field(raw, "zero_data_race")?,
        zero_arena_escape: json_bool_field(raw, "zero_arena_escape")?,
        capabilities_allowed: json_str_array_field(raw, "capabilities_allowed")?,
        z3_proven_fns: json_str_array_field(raw, "z3_proven_fns")?,
        obligations_proven: json_usize_field(raw, "obligations_proven")?,
        obligations_checked: json_usize_field(raw, "obligations_checked")?,
        cert_sha256: json_str_field(raw, "cert_sha256")?,
    })
}
