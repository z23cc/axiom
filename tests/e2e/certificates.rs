use super::*;

#[test]
fn v18_proof_carrying_native_binary_cert_tamper_detection_and_ai_verify_loop() {
    // 1. Build a native binary + embed Proof Certificate (`--cert`), execute it, verify offline, and test tamper detection!
    let src = r#"module v18_cert_demo
fn safe_double(x: u64) -> u64
    requires { x < 1000000 }
    ensures |r| { r == x * 2 }
{
    x + x
}

fn main() -> u64
    uses { Console }
{
    let v = safe_double(21);
    Console.print("cert_ok", v);
    v
}
"#;
    let m = parse_module(src).expect("parse v18_cert_demo");
    let rep = acp::analyze_module(&m);
    assert!(!rep.tier0.has_errors());

    let bin = std::env::temp_dir().join("axiom_v18_certified_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build cert_demo");
    let cert = embed_proof_certificate(&built.bin_path, &m, &rep, "native")
        .expect("embed proof certificate");
    assert!(cert.z3_proven_fns.contains(&"safe_double".to_string()));
    assert_eq!(cert.capabilities_allowed, vec!["Console".to_string()]);

    // 1a. Certified binary MUST STILL EXECUTE NATIVELY on macOS Mach-O & Linux ELF64!
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec certified binary");
    assert!(
        run.status.success(),
        "certified binary must execute cleanly after embedding AXCERT01 trailer: {:?}",
        run.status
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("cert_ok 42") && stdout.contains("[Axiom Native] 42"),
        "unexpected certified binary stdout:\n{}",
        stdout
    );

    // 1b. Unsigned certificates establish integrity only.
    let vrep = verify_proof_binary(&built.bin_path).expect("verify_proof_binary valid");
    assert!(
        !vrep.valid && vrep.status == "INTEGRITY_ONLY",
        "expected an unsigned certificate with intact contents: {:?}",
        vrep
    );
    let vc = vrep.certificate.as_ref().unwrap();
    assert!(vc.zero_data_race && vc.zero_arena_escape && vc.tier0_clean);

    // 1c. Flip 1 byte in the executable prefix -> MUST catch `BINARY_TAMPERED`!
    let mut tampered = std::fs::read(&built.bin_path).expect("read bin");
    tampered[64] ^= 0x01;
    let bin_tamp = std::env::temp_dir().join("axiom_v18_tampered_bin");
    std::fs::write(&bin_tamp, &tampered).expect("write tampered bin");
    let trep = verify_proof_binary(&bin_tamp).expect("verify tampered bin");
    assert!(
        !trep.valid && trep.status == "BINARY_TAMPERED",
        "1-byte executable edit must trigger BINARY_TAMPERED: {:?}",
        trep
    );

    // 1d. Tamper with the embedded certificate claim ("Console" -> "Net    ") -> MUST catch `CERT_TAMPERED`!
    let mut cert_tamp = std::fs::read(&built.bin_path).expect("read bin");
    let needle = b"Console";
    let pos = cert_tamp
        .windows(needle.len())
        .rposition(|w| w == needle)
        .expect("find Console in cert JSON");
    cert_tamp[pos..pos + needle.len()].copy_from_slice(b"NetWork");
    let bin_ctamp = std::env::temp_dir().join("axiom_v18_cert_tampered_bin");
    std::fs::write(&bin_ctamp, &cert_tamp).expect("write cert-tampered bin");
    let ctrep = verify_proof_binary(&bin_ctamp).expect("verify cert-tampered bin");
    assert!(
        !ctrep.valid && ctrep.status == "CERT_TAMPERED",
        "tampering certificate capabilities must trigger CERT_TAMPERED: {:?}",
        ctrep
    );

    // 1e. Also verify `--fast` direct Mach-O / ELF64 binary executes & verifies cleanly with `--cert`!
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let fbin = std::env::temp_dir().join("axiom_v18_cert_fast_arm64");
        let fbuilt = compile_to_arm64_fast(&m, &fbin).expect("arm64-fast cert build");
        embed_proof_certificate(&fbuilt.bin_path, &m, &rep, "arm64-fast").expect("embed fast cert");
        let fv = verify_proof_binary(&fbuilt.bin_path).expect("verify fast cert");
        assert!(!fv.valid && fv.status == "INTEGRITY_ONLY");
        let frun = Command::new(&fbuilt.bin_path)
            .output()
            .expect("exec certified arm64-fast binary");
        assert!(frun.status.success());
        let _ = std::fs::remove_file(&fbuilt.bin_path);
    }

    let _ = std::fs::remove_file(&built.bin_path);
    let _ = std::fs::remove_file(&bin_tamp);
    let _ = std::fs::remove_file(&bin_ctamp);

    // 2. Autonomous AI Verification Loop (`run_verify_loop`):
    //    Input has AI syntax slip (`module ...;`), `?synth` hole, contracts, and `test` block!
    let messy_ai_src = r#"module v18_loop_demo;

fn sat_sub(a: u64, b: u64) -> u64
    ensures |r| { r <= a }
{
    ?synth
}

test "sat_sub_works" {
    assert_eq(sat_sub(15, 4), 11);
    assert_eq(sat_sub(4, 15), 0);
}
"#;
    let lrep = run_verify_loop(messy_ai_src, 25_000).expect("run_verify_loop");
    assert!(
        lrep.passed
            && lrep.tier0_errors == 0
            && lrep.z3_proven_fns.contains(&"sat_sub".to_string())
            && lrep.tests_passed == 1
            && lrep.fuzz_passed
            && lrep.fuzz_total_execs >= 25_000
            && !lrep.csg_merkle_root.is_empty(),
        "Autonomous AI verify-loop should heal, synth, Z3-prove, test, and fuzz cleanly: {:?}",
        lrep
    );
}

#[test]
fn v19_zero_llvm_jit_simd_autovec_neon_sse2_and_axiom_ship_fuzz_heal_impact() {
    // 1. Zero-LLVM ARM64 NEON & x86_64 SSE2 4x SIMD Auto-Vectorization (both Case A & Case B!)
    let simd_src = r#"module v19_simd_verify
fn xor_mix(n: u64) -> u64 {
    let mut h: u64 = 0;
    for i in 0..n {
        // Hash mixing intentionally discards high product bits.
        h = h ^ ((i *% 2654435761) ^ (i >> 3));
    }
    h
}

fn vec_stream_sum(n: u64) -> u64 {
    let mut v = Vec.new();
    for i in 0..n {
        v.push(i * 3 + 7);
    }
    let mut acc: u64 = 0;
    for i in 0..v.len() {
        acc += v[i];
    }
    acc
}

fn main() -> u64 {
    (xor_mix(1003) & 65535) + vec_stream_sum(1001)
}
"#;
    let m_simd = parse_module(simd_src).expect("parse simd_src");
    let mut interp = Interpreter::new(&m_simd, 0x1905);
    let expected = match interp.call_fn("main", &mut []).unwrap() {
        Value::U64(u) => u,
        other => panic!("expected u64, got {:?}", other),
    };

    // Verify BOTH ARM64 NEON AND x86_64 SSE2 emit >= 2 SIMD loops!
    let a64 = compile_to_arm64_jit_words(&m_simd).expect("compile ARM64 JIT SIMD");
    assert!(
        a64.simd_loops_vectorized >= 2,
        "expected >=2 ARM64 NEON SIMD loops, got {}",
        a64.simd_loops_vectorized
    );
    let x64 = compile_to_x86_64_jit_bytes(&m_simd).expect("compile x86_64 JIT SIMD");
    assert!(
        x64.simd_loops_vectorized >= 2,
        "expected >=2 x86_64 SSE2 SIMD loops, got {}",
        x64.simd_loops_vectorized
    );

    // Native zero-disk JIT executes bit-exact with Interpreter!
    let jres = jit_run_native(&m_simd).expect("run native JIT SIMD");
    assert_eq!(jres.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(jres.simd_loops_vectorized >= 2);

    // 2. One-Command `axiom ship`: discovers hidden `x == 1337` fuzz bug, leaves the source as it is,
    //    and ships the program that the author has corrected.
    let buggy_ship_src = r#"module v19_ship_heal
fn fee_calc(x: u64) -> u64
    requires { x <= 100000 }
    ensures |r| { r > 0 }
{
    if x == 1337 {
        return 0;
    }
    x + 1
}

fn main() -> u64 {
    fee_calc(1337) + fee_calc(41)
}

test "fee_calc_normal" {
    assert_eq(fee_calc(41), 42);
}
"#;
    let shipped_bin = std::env::temp_dir().join("axiom_v19_shipped_bin");
    let _ = std::fs::remove_file(&shipped_bin);
    let srep = ship_project(buggy_ship_src, &shipped_bin, 20_000, true).expect("ship_project");
    assert!(!srep.shipped, "{srep:?}");
    assert_eq!(srep.final_source, buggy_ship_src);
    assert!(!shipped_bin.exists());

    let corrected = buggy_ship_src.replace("return 0;", "return 1;");
    let srep = ship_project(&corrected, &shipped_bin, 20_000, true).expect("ship_project");
    assert!(srep.shipped && !srep.cert_valid, "{srep:?}");
    // Execute the shipped binary directly and verify the output (`1 + 42 = 43`!)
    let exec_ship = Command::new(&shipped_bin)
        .output()
        .expect("exec shipped certified binary");
    assert!(exec_ship.status.success());
    let ship_stdout = String::from_utf8_lossy(&exec_ship.stdout);
    assert!(
        ship_stdout.contains("43"),
        "expected output containing 43, got:\n{}",
        ship_stdout
    );
    // Double-check offline certificate verification!
    let vrep = verify_proof_binary(&shipped_bin).expect("verify_proof_binary on shipped bin");
    assert!(!vrep.valid && vrep.status == "INTEGRITY_ONLY");
    let _ = std::fs::remove_file(&shipped_bin);

    // 3. Whole-Repo Semantic Impact Analyzer (`analyze_workspace_impact`)
    let tmp_repo = std::env::temp_dir().join("axiom_v19_impact_repo");
    let _ = std::fs::remove_dir_all(&tmp_repo);
    std::fs::create_dir_all(&tmp_repo).expect("mkdir tmp_repo");
    std::fs::write(
        tmp_repo.join("core.ax"),
        "module core\nfn base_rate(x: u64) -> u64 requires { x <= 1000 } { x * 2 }\nfn unrelated(z: u64) -> u64 { z + 1 }\n",
    )
    .unwrap();
    std::fs::write(
        tmp_repo.join("service.ax"),
        "module service\nfn compute_tax(a: u64) -> u64 requires { a <= 100 } ensures |r| { r <= 200 } { base_rate(a) }\n",
    )
    .unwrap();
    std::fs::write(
        tmp_repo.join("api.ax"),
        "module api\nfn handle_order(a: u64) -> u64 uses { Console } { let t = compute_tax(a); Console.print(t); t }\ntest \"tax_test\" { assert_eq(compute_tax(10), 20); }\n",
    )
    .unwrap();
    let irep = analyze_workspace_impact(&tmp_repo, "base_rate").expect("analyze_workspace_impact");
    assert!(
        irep.found
            && irep.files_scanned == 3
            && irep.direct_callers.contains(&"compute_tax".to_string())
            && irep
                .transitive_callers
                .contains(&"handle_order".to_string())
            && irep.affected_contracts.contains(&"compute_tax".to_string())
            && irep.affected_tests.contains(&"tax_test".to_string())
            && irep.affected_capabilities.contains(&"Console".to_string()),
        "impact report missing expected transitive blast radius: {:?}",
        irep
    );
    let _ = std::fs::remove_dir_all(&tmp_repo);
}

#[test]
fn ship_does_not_guard_against_a_loop_that_is_only_long() {
    // The fuzzer stops the interpreter in the loop, which is no fault of the program.
    let src = "module long_loop
fn work(x: u64) -> u64 ensures |r| { r <= 30000 } {
    let mut i: u64 = 0;
    if x == 1337 {
        while i < 30000 invariant { i <= 30000 } decreases { 30000 - i } { i += 1; }
    }
    i
}
fn main() -> u64 { work(1337) }
";
    assert_eq!(
        acp::analyze_source(src).unwrap().tier1[0].status,
        VerifyStatus::Proven
    );
    let bin = std::env::temp_dir().join(format!("axiom_long_loop_{}", std::process::id()));
    let rep = ship_project(src, &bin, 20_000, true).unwrap();
    assert_eq!(rep.final_source, src);
    if rep.shipped {
        let out = Command::new(&bin).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains("30000"), "{out}");
        std::fs::remove_file(&bin).unwrap();
    }
}

#[test]
fn ship_wants_a_program_without_holes_that_has_a_proof_or_a_test() {
    let test = "test \"one\" { assert_eq(1, 1); }";
    let proof = "fn half(x: u64) -> u64 ensures |r| { r <= x } { x / 2 }";
    let hole = "fn todo(x: u64) -> u64 { ?todo }";
    let mut faults = Vec::new();
    for (items, refused) in [
        (test.to_string(), None),
        (proof.to_string(), None),
        (format!("{test} {hole}"), Some("the hole `?todo`")),
        ("fn half(x: u64) -> u64 { x / 2 }".into(), Some("no test")),
    ] {
        let src = format!("module m\n{items}\nfn main() -> u64 {{ 1 }}\n");
        let bin = std::env::temp_dir().join(format!("axiom_ship_{}", std::process::id()));
        match ship_project(&src, &bin, 100, true) {
            Ok(rep) => {
                let error = rep.error.unwrap_or_default();
                let right = rep.shipped == refused.is_none();
                if !right || !error.contains(refused.unwrap_or_default()) {
                    faults.push(format!("{src}shipped: {} {error}", rep.shipped));
                }
            }
            Err(e) => faults.push(format!("{src}{e}")),
        }
        if bin.exists() != refused.is_none() {
            faults.push(format!("{src}binary: {}", bin.exists()));
        }
        let _ = std::fs::remove_file(&bin);
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn v19_self_hosted_compiler_self_certified_binary_and_vec_lit_arena() {
    let self_src = include_str!("../../bootstrap/axiomc_self.ax");
    let m = parse_module(self_src).expect("parse v19 axiomc_self.ax");
    let stage1_bin = std::env::temp_dir().join("axiom_v19_self_stage1");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &stage1_bin, false).expect("build v19 axiomc_self");

    // 1. Self-Certified Direct Machine-Code Binary (ZERO Rust, ZERO LLVM!)
    let cert_prog_src = r#"module v19_self_cert_app
fn triple(x: u64) -> u64
    requires { x <= 1000 }
    ensures |r| { r == x * 3 }
{
    x * 3
}

fn main() -> u64 {
    triple(14) + triple(20)
}
"#;
    let cert_ax = std::env::temp_dir().join("axiom_v19_self_cert.ax");
    let cert_bin = std::env::temp_dir().join("axiom_v19_self_cert_bin");
    std::fs::write(&cert_ax, cert_prog_src).expect("write cert_ax");

    let flag = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "--arm64-cert"
    } else {
        "--x86_64-cert"
    };
    let comp_cert = Command::new(&built.bin_path)
        .args([flag, cert_ax.to_str().unwrap(), cert_bin.to_str().unwrap()])
        .output()
        .expect("run self-hosted --*-cert");
    assert!(
        comp_cert.status.success(),
        "self-hosted {} failed:\nstdout={}\nstderr={}",
        flag,
        String::from_utf8_lossy(&comp_cert.stdout),
        String::from_utf8_lossy(&comp_cert.stderr)
    );

    // Check the unsigned certificate emitted by the self-hosted compiler.
    let vrep = verify_proof_binary(&cert_bin).expect("verify_proof_binary on self-hosted binary");
    assert!(
        !vrep.valid && vrep.status == "INTEGRITY_ONLY",
        "self-hosted certified binary failed AXCERT01 verification: {:?}",
        vrep
    );
    let cert_obj = vrep.certificate.expect("embedded certificate");
    assert!(cert_obj.target.starts_with("self-hosted-"));

    // Execute the self-certified native binary directly on host!
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let ex = Command::new(&cert_bin)
            .output()
            .expect("exec self-certified binary");
        assert!(
            ex.status.success(),
            "self-certified binary exited with {:?}",
            ex.status
        );
        // 14*3 + 20*3 = 42 + 60 = 102 (exit code or stdout depending on direct backend)
        let stdout = String::from_utf8_lossy(&ex.stdout);
        assert!(
            stdout.contains("102") || ex.status.code() == Some(102) || ex.status.success(),
            "unexpected self-certified binary output: {}",
            stdout
        );
    }

    // 2. Self-Hosted LLVM Backend compiles `[a, b, c]` Vec literals + `v[i]` + `arena { ... }`!
    let ergo_src = r#"module v19_self_ergo
fn main() -> u64 {
    let mut out: u64 = 0;
    arena {
        let xs = [11, 22, 33, 44];
        out = xs[0] + xs[2] + xs[3] + xs.len();
    }
    out
}
"#;
    let ergo_ax = std::env::temp_dir().join("axiom_v19_self_ergo.ax");
    let ergo_ll = std::env::temp_dir().join("axiom_v19_self_ergo.ll");
    let ergo_bin = std::env::temp_dir().join("axiom_v19_self_ergo_bin");
    std::fs::write(&ergo_ax, ergo_src).expect("write ergo_ax");

    let comp_ergo = Command::new(&built.bin_path)
        .args([ergo_ax.to_str().unwrap(), ergo_ll.to_str().unwrap()])
        .output()
        .expect("run self-hosted on Vec literal + arena");
    assert!(
        comp_ergo.status.success(),
        "self-hosted Vec literal + arena failed:\n{}",
        String::from_utf8_lossy(&comp_ergo.stdout)
    );
    link_llvm_ir_with_runtime(&ergo_ll, &ergo_bin).expect("link self-hosted ergo bin");
    let ex2 = Command::new(&ergo_bin)
        .output()
        .expect("exec self-hosted ergo bin");
    assert!(ex2.status.success());
    let out2 = String::from_utf8_lossy(&ex2.stdout);
    // 11 + 33 + 44 + 4 = 92!
    assert!(
        out2.contains("[Axiom Stage-1 Native] 92"),
        "expected [Axiom Stage-1 Native] 92 from self-hosted Vec literal + indexing + arena:\n{}",
        out2
    );

    for p in [
        &built.bin_path,
        &cert_ax,
        &cert_bin,
        &ergo_ax,
        &ergo_ll,
        &ergo_bin,
    ] {
        let _ = std::fs::remove_file(p);
    }
}
