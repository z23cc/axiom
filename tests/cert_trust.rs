use axiom::{acp, cert::*, parser::parse_module};
use ed25519_dalek::SigningKey;
use std::{fs, process::Command};

const SOURCE: &str = "module signed_demo\nfn main() -> u64 { 42 }\n";

#[test]
fn trust_requires_authenticated_claims_and_binary() {
    let path = std::env::temp_dir().join(format!("axiom-trust-{}", std::process::id()));
    fs::write(&path, b"payload").unwrap();
    let m = parse_module(SOURCE).unwrap();
    let report = acp::analyze_module(&m);
    let signer = SigningKey::from_bytes(&[1; 32]);
    let trusted = signer.verifying_key();
    let verify = || verify_with_key(&path, Some(&trusted)).unwrap();
    embed_proof_certificate(&path, &m, &report, "native").unwrap();
    assert_eq!(verify().status, "UNSIGNED");
    let unsigned = verify_proof_binary(&path).unwrap();
    assert!(!unsigned.valid && unsigned.status == "INTEGRITY_ONLY");
    embed_with_key(&path, &m, &report, "native", Some(&signer)).unwrap();
    let valid = verify();
    assert!(valid.valid && valid.status == "VALID");
    assert!(render_cert_verify_human(&valid).contains("Tier 1 coverage"));
    assert!(!verify_proof_binary(&path).unwrap().valid);
    assert_eq!(
        verify_with_key(
            &path,
            Some(&SigningKey::from_bytes(&[2; 32]).verifying_key())
        )
        .unwrap()
        .status,
        "INVALID_SIGNATURE"
    );
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(verify().status, "BINARY_TAMPERED");
    bytes[0] ^= 1;
    let start = bytes.len() - 80;
    bytes[start] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(verify().status, "INVALID_SIGNATURE");
    bytes[start] ^= 1;
    // A fresh checksum for different claims cannot reuse the original signature.
    embed_proof_certificate(&path, &m, &report, "other").unwrap();
    let mut forged = fs::read(&path).unwrap();
    forged.truncate(forged.len() - 16);
    forged.extend_from_slice(&bytes[start..start + 64]);
    forged.extend_from_slice(&((forged.len() - 7) as u64).to_le_bytes());
    forged.extend_from_slice(b"AXCERT02");
    fs::write(&path, forged).unwrap();
    assert_eq!(verify().status, "INVALID_SIGNATURE");
    fs::remove_file(path).unwrap();
}

#[test]
fn cli_requires_explicit_trust_or_integrity_mode() {
    let dir = std::env::temp_dir().join(format!("axiom-cert-cli-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.ax"), SOURCE).unwrap();
    let key = SigningKey::from_bytes(&[3; 32]);
    fs::write(dir.join("seed"), key.to_bytes()).unwrap();
    fs::write(dir.join("public"), key.verifying_key().to_bytes()).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    let build = run(&[
        "build",
        "main.ax",
        "--target",
        "x86_64-fast",
        "-o",
        "app",
        "--cert",
        "--sign-key",
        "seed",
    ]);
    assert!(build.status.success(), "{build:?}");
    let checked = run(&["verify-bin", "app", "--trusted-key", "public", "--json"]);
    assert!(checked.status.success(), "{checked:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(parsed["valid"], true);
    assert!(parsed["certificate"]["tier1_results"].is_array());
    assert!(!run(&["verify-bin", "app"]).status.success());
    assert!(
        run(&["verify-bin", "app", "--integrity-only"])
            .status
            .success()
    );
    assert!(
        !run(&[
            "verify-bin",
            "app",
            "--trusted-key",
            "public",
            "--integrity-only"
        ])
        .status
        .success()
    );
    assert!(
        !run(&["build", "main.ax", "--cert", "--sign-key", "missing"])
            .status
            .success()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_checksum_is_only_integrity_evidence() {
    use axiom::sha256::sha256_hex;
    let path = std::env::temp_dir().join(format!("axiom-legacy-{}", std::process::id()));
    let mut bytes = b"payload".to_vec();
    let hash = sha256_hex(&bytes);
    let payload = format!(
        "v=1.9.0|mod=demo|tgt=native|bin={hash}|len=7|merkle={hash}|t0=true|zdr=true|zae=true|caps=|z3=|op=0|oc=0"
    );
    let json = serde_json::json!({
        "version":"1.9.0","module":"demo","target":"native","binary_sha256":hash,
        "binary_bytes":7,"csg_merkle_root":hash,"tier0_clean":true,"zero_data_race":true,
        "zero_arena_escape":true,"capabilities_allowed":[],"z3_proven_fns":[],
        "obligations_proven":0,"obligations_checked":0,"cert_sha256":sha256_hex(payload.as_bytes())
    })
    .to_string();
    bytes.extend_from_slice(json.as_bytes());
    bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
    bytes.extend_from_slice(b"AXCERT01");
    fs::write(&path, bytes).unwrap();
    let result = verify_proof_binary(&path).unwrap();
    assert!(!result.valid && result.status == "INTEGRITY_ONLY");
    assert!(render_cert_verify_human(&result).contains("unavailable"));
    fs::remove_file(path).unwrap();
}

#[test]
fn unsigned_writer_preserves_axcert01_checksum_order() {
    use axiom::sha256::sha256_hex;
    let path = std::env::temp_dir().join(format!("axiom-legacy-write-{}", std::process::id()));
    fs::write(&path, b"payload").unwrap();
    let m = parse_module(SOURCE).unwrap();
    let c = embed_proof_certificate(&path, &m, &acp::analyze_module(&m), "native").unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert!(bytes.ends_with(b"AXCERT01"));
    let json: serde_json::Value = serde_json::from_slice(&bytes[7..bytes.len() - 16]).unwrap();
    assert!(json.get("tier1_results").is_none());
    let legacy = format!(
        "v={}|mod=signed_demo|tgt=native|bin={}|len=7|merkle={}|t0=true|zdr=true|zae=true|caps=|z3=|op=0|oc=0",
        c.version,
        sha256_hex(b"payload"),
        c.csg_merkle_root
    );
    assert_eq!(json["cert_sha256"], sha256_hex(legacy.as_bytes()));
}
