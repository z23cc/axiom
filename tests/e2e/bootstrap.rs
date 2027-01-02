use super::*;

#[test]
fn stage1_self_hosted_compiler_bootstraps_and_compiles_native_binary() {
    // 1. Stage-0 loads, Tier-0 verifies, and Z3-proves the 5-file self-hosted Axiom compiler!
    let ws = load_workspace(Path::new("bootstrap/axiomc.ax")).expect("load bootstrap workspace");
    assert_eq!(ws.files.len(), 5);
    let rep = acp::analyze_module(&ws.merged);
    assert!(
        !rep.tier0.has_errors(),
        "bootstrap compiler Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    assert!(proven.contains("lexer__is_digit"));
    assert!(proven.contains("lexer__is_ident_cont"));

    // 2. Stage-0 compiles `bootstrap/axiomc.ax` -> standalone native binary `axiomc_stage1`!
    let stage1_bin = temp_path("axiom_test_stage1_compiler");
    let built = compile_to_native(&ws.merged, &proven, &stage1_bin, false)
        .expect("Stage-0 compile axiomc_stage1");
    assert!(built.soa_tables.contains(&"lexer__Tokens".to_string()));
    assert!(built.soa_tables.contains(&"parser__AstNodes".to_string()));

    // 3. Stage-1 (written 100% in Axiom!) compiles `examples/bootstrap/bootstrap_target.ax` -> LLVM IR!
    let stage1_ll = temp_path("axiom_test_stage1_out.ll");
    let s1_run = Command::new(&built.bin_path)
        .args([
            "examples/bootstrap/bootstrap_target.ax",
            stage1_ll.to_str().unwrap(),
        ])
        .output()
        .expect("run axiomc_stage1");
    assert!(
        s1_run.status.success(),
        "axiomc_stage1 failed: {}",
        String::from_utf8_lossy(&s1_run.stdout)
    );
    let s1_out = String::from_utf8_lossy(&s1_run.stdout);
    assert!(s1_out.contains("[axiomc stage-1] OK"), "got: {}", s1_out);

    // 4. Compile Stage-1's emitted LLVM IR -> native executable and run!
    let clang_bin = if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
        "/opt/homebrew/opt/llvm/bin/clang"
    } else {
        "clang"
    };
    let prog_bin = temp_path("axiom_test_stage1_prog");
    let cc = Command::new(clang_bin)
        .args([
            "-O3",
            "-Wno-override-module",
            stage1_ll.to_str().unwrap(),
            "-o",
            prog_bin.to_str().unwrap(),
        ])
        .output()
        .expect("compile stage-1 emitted LLVM IR");
    assert!(
        cc.status.success(),
        "clang failed on Stage-1 LLVM IR:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );

    let prog_run = Command::new(&prog_bin)
        .output()
        .expect("run stage-1 compiled binary");
    assert!(prog_run.status.success());
    let prog_stdout = String::from_utf8_lossy(&prog_run.stdout);
    // fib(20)=6765 + fact(10)=3628800 + gcd(1071,462)=21 == 3635586
    assert!(
        prog_stdout.contains("[Axiom Stage-1 Native] 3635586"),
        "expected exact 3635586 from Stage-1 compiled binary, got: {}",
        prog_stdout
    );

    // 5. Stage-1's own MVS checker rejects mutating an immutable `let` binding!
    let bad_ax = temp_path("axiom_test_stage1_bad_mvs.ax");
    let bad_ll = temp_path("axiom_test_stage1_bad_mvs.ll");
    std::fs::write(
        &bad_ax,
        "module bad_mvs\nfn main() -> u64 {\n    let x: u64 = 1;\n    x = 2;\n    x\n}\n",
    )
    .unwrap();
    let bad_run = Command::new(&built.bin_path)
        .args([bad_ax.to_str().unwrap(), bad_ll.to_str().unwrap()])
        .output()
        .expect("run stage-1 on bad MVS");
    let bad_out = String::from_utf8_lossy(&bad_run.stdout);
    assert!(
        bad_out.contains("Stage-1 MVS Error") && bad_run.status.code() == Some(3),
        "expected Stage-1 MVS rejection (code 3), got {}: {}",
        bad_run.status,
        bad_out
    );
    assert!(!bad_ll.exists());

    let _ = std::fs::remove_file(&built.bin_path);
    let _ = std::fs::remove_file(&stage1_ll);
    let _ = std::fs::remove_file(&prog_bin);
    let _ = std::fs::remove_file(&bad_ax);
    let _ = std::fs::remove_file(&bad_ll);
}

#[test]
fn stage2_fixed_point_self_hosting_bootstrap_converges_bit_for_bit() {
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(
        !rep.tier0.has_errors(),
        "axiomc_self.ax Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    assert!(proven.contains("boot_loader__is_digit"));
    assert!(proven.contains("boot_loader__is_ident_start"));
    assert!(proven.contains("boot_loader__is_ident_cont"));
    assert!(proven.contains("boot_loader__is_space"));
    assert!(proven.contains("boot_loader__is_digit_byte"));
    assert!(proven.contains("boot_loader__is_ident_start_byte"));
    assert!(proven.contains("boot_loader__is_ident_cont_byte"));
    assert!(proven.contains("boot_loader__is_space_byte"));

    let tmp = temp_folder();
    let stage1_bin = tmp.join("axiom_fp_stage1_bin");
    let stage2_ll = tmp.join("axiom_fp_stage2.ll");
    let stage2_bin = tmp.join("axiom_fp_stage2_bin");
    let stage3_ll = tmp.join("axiom_fp_stage3.ll");
    let target_ll = tmp.join("axiom_fp_target.ll");
    let target_bin = tmp.join("axiom_fp_target_bin");
    let shadow_ax = tmp.join("axiom_fp_shadow.ax");
    let shadow_ll = tmp.join("axiom_fp_shadow.ll");
    let shadow_bin = tmp.join("axiom_fp_shadow_bin");
    let bad_ax = tmp.join("axiom_fp_bad_mvs.ax");
    let bad_ll = tmp.join("axiom_fp_bad_mvs.ll");

    // Stage-0 (Rust) compiles `bootstrap/axiomc_self.ax` -> native `axiomc_stage1`
    let built = compile_to_native(&ws.merged, &proven, &stage1_bin, false)
        .expect("Stage-0 build axiomc_stage1");
    assert!(built.soa_tables.len() >= 13);

    // Stage-1 (written 100% in Axiom!) compiles `bootstrap/axiomc_self.ax` -> `stage2.ll`
    let s1 = Command::new(&stage1_bin)
        .args([self_path.to_str().unwrap(), stage2_ll.to_str().unwrap()])
        .output()
        .expect("run axiomc_stage1 on itself");
    assert!(
        s1.status.success(),
        "Stage-1 self-compile failed:\n{}{}",
        String::from_utf8_lossy(&s1.stdout),
        String::from_utf8_lossy(&s1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&s1.stdout).contains("[axiomc-self] OK"),
        "Stage-1 stdout: {}",
        String::from_utf8_lossy(&s1.stdout)
    );

    // Link `stage2.ll` + Axiom native runtime -> `axiomc_stage2` (built purely by Axiom!)
    link_llvm_ir_with_runtime(&stage2_ll, &stage2_bin).expect("link stage2.ll -> axiomc_stage2");

    // Stage-2 (compiled purely by Axiom!) compiles `bootstrap/axiomc_self.ax` -> `stage3.ll`
    let s2 = Command::new(&stage2_bin)
        .args([self_path.to_str().unwrap(), stage3_ll.to_str().unwrap()])
        .output()
        .expect("run axiomc_stage2 on itself");
    assert!(
        s2.status.success(),
        "Stage-2 self-compile failed:\n{}{}",
        String::from_utf8_lossy(&s2.stdout),
        String::from_utf8_lossy(&s2.stderr)
    );

    // BIT-FOR-BIT FIXED-POINT CONVERGENCE: sha256(stage2.ll) == sha256(stage3.ll)
    let bytes2 = std::fs::read(&stage2_ll).expect("read stage2.ll");
    let bytes3 = std::fs::read(&stage3_ll).expect("read stage3.ll");
    assert!(bytes2.len() > 250_000, "unexpectedly small stage2.ll");
    let hash2 = sha256_hex(&bytes2);
    let hash3 = sha256_hex(&bytes3);
    assert_eq!(
        hash2, hash3,
        "fixed-point SHA-256 mismatch: stage2={} vs stage3={}",
        hash2, hash3
    );
    assert_eq!(
        bytes2, bytes3,
        "stage2.ll and stage3.ll must be 100% byte-identical!"
    );

    // Stage-2 compiles `examples/bootstrap/bootstrap_target.ax` -> native binary -> outputs 3635586!
    let t_out = Command::new(&stage2_bin)
        .args([
            "examples/bootstrap/bootstrap_target.ax",
            target_ll.to_str().unwrap(),
        ])
        .output()
        .expect("Stage-2 compile bootstrap_target.ax");
    assert!(t_out.status.success());
    link_llvm_ir_with_runtime(&target_ll, &target_bin).expect("link Stage-2 target binary");
    let t_run = Command::new(&target_bin).output().expect("run target");
    assert!(t_run.status.success());
    assert!(
        String::from_utf8_lossy(&t_run.stdout).contains("[Axiom Stage-1 Native] 3635586"),
        "expected 3635586 from Stage-2 compiled binary, got: {}",
        String::from_utf8_lossy(&t_run.stdout)
    );

    // Stage-2 lexical block shadowing check
    std::fs::write(
        &shadow_ax,
        "module sh\nfn main() -> u64 {\n  let x: u64 = 10;\n  if 1 == 1 {\n    let x: u64 = 99;\n  }\n  x\n}\n",
    )
    .unwrap();
    let sh_c = Command::new(&stage2_bin)
        .args([shadow_ax.to_str().unwrap(), shadow_ll.to_str().unwrap()])
        .output()
        .expect("Stage-2 compile shadow_test");
    assert!(sh_c.status.success());
    link_llvm_ir_with_runtime(&shadow_ll, &shadow_bin).expect("link shadow_test");
    let sh_r = Command::new(&shadow_bin).output().expect("run shadow_test");
    assert!(
        String::from_utf8_lossy(&sh_r.stdout).contains("[Axiom Stage-1 Native] 10"),
        "expected outer x=10 after inner shadow, got: {}",
        String::from_utf8_lossy(&sh_r.stdout)
    );

    // Stage-2 MVS immutability enforcement
    std::fs::write(
        &bad_ax,
        "module bad\nfn main() -> u64 {\n  let x: u64 = 1;\n  x = 2;\n  x\n}\n",
    )
    .unwrap();
    let b_run = Command::new(&stage2_bin)
        .args([bad_ax.to_str().unwrap(), bad_ll.to_str().unwrap()])
        .output()
        .expect("Stage-2 reject bad MVS");
    let b_out = String::from_utf8_lossy(&b_run.stdout);
    assert!(
        b_out.contains("Stage-1 MVS Error") && b_run.status.code() == Some(3),
        "expected Stage-2 MVS rejection (code 3), got {}: {}",
        b_run.status,
        b_out
    );
    assert!(!bad_ll.exists());

    for p in [
        &stage1_bin,
        &stage2_ll,
        &stage2_bin,
        &stage3_ll,
        &target_ll,
        &target_bin,
        &shadow_ax,
        &shadow_ll,
        &shadow_bin,
        &bad_ax,
        &bad_ll,
    ] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn stage2_self_hosted_z3_multifile_wasm_and_arm64_direct_backends() {
    // 1. Build Stage-1 from Stage-0, then build Stage-2 purely using Stage-1 (100% Axiom!)
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();

    let tmp = temp_folder();
    let s1_bin = tmp.join("axiom_v09_s1");
    let s2_ll = tmp.join("axiom_v09_s2.ll");
    let s2_bin = tmp.join("axiom_v09_s2");
    let target_wasm = tmp.join("axiom_v09_target.wasm");
    let target_a64 = tmp.join("axiom_v09_target_arm64");
    let mf_wasm = tmp.join("axiom_v09_mf.wasm");
    let mf_a64 = tmp.join("axiom_v09_mf_arm64");
    let bad_z3_ax = tmp.join("axiom_v09_bad_z3.ax");

    compile_to_native(&ws.merged, &proven, &s1_bin, false).expect("build stage1");
    let s1_out = Command::new(&s1_bin)
        .args([self_path.to_str().unwrap(), s2_ll.to_str().unwrap()])
        .output()
        .expect("run stage1");
    assert!(s1_out.status.success());
    let s1_txt = String::from_utf8_lossy(&s1_out.stdout);
    // Stage-1 proves the four byte predicates and their four guarded callers.
    let proof_report = "[axiomc-self] Z3 Formal Verification: PROVEN functions: 8";
    assert!(
        s1_txt.lines().any(|line| line == proof_report),
        "expected self-hosted Z3 to prove 8 lexer contracts, got:\n{s1_txt}"
    );
    link_llvm_ir_with_runtime(&s2_ll, &s2_bin).expect("link stage2");

    // Unlike compilation, --verify-only rejects calls relying on runtime precondition checks.
    let verify = Command::new(&s2_bin)
        .arg("--verify-only")
        .arg(self_path)
        .output()
        .expect("run stage2 --verify-only on itself");
    let verify_txt = String::from_utf8_lossy(&verify.stdout);
    assert!(
        verify.status.success()
            && verify_txt.lines().any(|line| line == proof_report)
            && verify_txt.contains("[axiomc-self] VERIFY OK"),
        "Stage-2 self-verification failed:\n{verify_txt}{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    // 2. Stage-2 built-in Z3 catches & rejects a broken `ensures` contract (exit code 5)!
    std::fs::write(
        &bad_z3_ax,
        "module bad_z3\nfn broken(a: u64, b: u64) -> u64\n  requires { a <= 100, b <= 100 }\n  ensures |r| { r == a + b }\n{\n  a + b + 1\n}\nfn main() -> u64 { broken(1, 2) }\n",
    )
    .unwrap();
    let bad_run = Command::new(&s2_bin)
        .args(["--verify-only", bad_z3_ax.to_str().unwrap()])
        .output()
        .expect("run stage2 --verify-only on broken contract");
    let bad_txt = String::from_utf8_lossy(&bad_run.stdout);
    assert!(
        bad_txt.contains("Stage-2 Z3 Proof FAILED") && bad_run.status.code() == Some(5),
        "expected Stage-2 Z3 rejection (code 5), got {}:\n{}",
        bad_run.status,
        bad_txt
    );

    // 3. Stage-2 Direct WebAssembly 1.0 Binary (`--wasm`, ZERO clang / ZERO LLVM!)
    let w_run = Command::new(&s2_bin)
        .args([
            "--wasm",
            "examples/bootstrap/bootstrap_target.ax",
            target_wasm.to_str().unwrap(),
        ])
        .output()
        .expect("stage2 --wasm target");
    assert!(w_run.status.success());
    let w_txt = String::from_utf8_lossy(&w_run.stdout);
    assert!(w_txt.contains("[axiomc-self] WASM OK"), "got: {}", w_txt);

    let js = format!(
        "const fs = require('fs');\n\
         WebAssembly.instantiate(fs.readFileSync({})).then(({{instance}}) => {{\n\
           process.stdout.write(instance.exports.main().toString());\n\
         }});",
        serde_esc_path(&target_wasm)
    );
    let node_out = Command::new("node")
        .args(["-e", &js])
        .output()
        .expect("node wasm");
    assert!(
        node_out.status.success(),
        "{}",
        String::from_utf8_lossy(&node_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), "3635586");

    // 4. Stage-2 Multi-File Diamond Import + Cross-File Interprocedural Z3 + Direct Wasm!
    let mf_w = Command::new(&s2_bin)
        .args([
            "--wasm",
            "examples/bootstrap_multifile/app_main.ax",
            mf_wasm.to_str().unwrap(),
        ])
        .output()
        .expect("stage2 --wasm multifile");
    assert!(mf_w.status.success());
    let mf_w_txt = String::from_utf8_lossy(&mf_w.stdout);
    assert!(
        mf_w_txt.contains("Z3 Formal Verification: PROVEN functions: 2")
            && mf_w_txt.contains("modules: 3"),
        "expected 3 modules + 2 cross-file Z3 proofs, got:\n{}",
        mf_w_txt
    );
    let js_mf = format!(
        "const fs = require('fs');\n\
         WebAssembly.instantiate(fs.readFileSync({})).then(({{instance}}) => {{\n\
           process.stdout.write(instance.exports.main().toString());\n\
         }});",
        serde_esc_path(&mf_wasm)
    );
    let node_mf = Command::new("node")
        .args(["-e", &js_mf])
        .output()
        .expect("node mf wasm");
    assert!(node_mf.status.success());
    assert_eq!(String::from_utf8_lossy(&node_mf.stdout).trim(), "400");

    // 5. Stage-2 Direct Native ARM64 Mach-O Machine Code (`--arm64`, ZERO clang/ld/codesign/LLVM!)
    for (ax_in, bin_out, expected_num) in [
        (
            "examples/bootstrap/bootstrap_target.ax",
            &target_a64,
            "3635586",
        ),
        ("examples/bootstrap_multifile/app_main.ax", &mf_a64, "400"),
    ] {
        let a_run = Command::new(&s2_bin)
            .args(["--arm64", ax_in, bin_out.to_str().unwrap()])
            .output()
            .expect("stage2 --arm64");
        assert!(a_run.status.success());
        let a_txt = String::from_utf8_lossy(&a_run.stdout);
        assert!(a_txt.contains("ARM64 DIRECT OK"), "got: {}", a_txt);

        // Verify valid 64-bit ARM64 Mach-O header + embedded SHA-256 SuperBlob on ALL platforms!
        let bytes = std::fs::read(bin_out).expect("read arm64 macho");
        assert!(bytes.len() > 16384);
        assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]); // MH_MAGIC_64
        assert_eq!(&bytes[4..8], &[0x0C, 0x00, 0x00, 0x01]); // CPU_TYPE_ARM64
        assert_eq!(&bytes[16384..16388], &[0xFA, 0xDE, 0x0C, 0xC0]); // CSMAGIC_EMBEDDED_SIGNATURE

        // On Apple Silicon macOS, execute the raw self-emitted ARM64 binary directly on hardware!
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let exec_out = Command::new(bin_out).output().expect("exec direct arm64");
            assert!(
                exec_out.status.success(),
                "direct ARM64 Mach-O execution failed: {:?}",
                exec_out
            );
            let expected = format!("[Axiom ARM64 Direct] {}", expected_num);
            assert!(
                String::from_utf8_lossy(&exec_out.stdout).contains(&expected),
                "expected '{}', got: {}",
                expected,
                String::from_utf8_lossy(&exec_out.stdout)
            );
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        let _ = expected_num;
    }

    for p in [
        &s1_bin,
        &s2_ll,
        &s2_bin,
        &target_wasm,
        &target_a64,
        &mf_wasm,
        &mf_a64,
        &bad_z3_ax,
    ] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn v10_self_hosted_arm64_regalloc_tco_and_constant_folding() {
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(!rep.tier0.has_errors());
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();

    let tmp = temp_folder();
    let s1_bin = tmp.join("axiom_v10_tco_s1");
    let tco_ax = tmp.join("axiom_v10_tco.ax");
    let tco_bin = tmp.join("axiom_v10_tco_arm64");

    compile_to_native(&ws.merged, &proven, &s1_bin, false).expect("build s1");
    // 100,000 recursive tail calls (verifies O(1) stack TCO!) + register loop + constant folding!
    std::fs::write(
        &tco_ax,
        "module tco_test\n\
         fn tail_sum(n: u64, acc: u64) -> u64 {\n\
           if n == 0 { return acc; }\n\
           tail_sum(n - 1, acc + n)\n\
         }\n\
         fn main() -> u64 {\n\
           let c = 100 + 200 * 3;\n\
           tail_sum(100000, c)\n\
         }\n",
    )
    .unwrap();
    let run_c = Command::new(&s1_bin)
        .args([
            "--arm64",
            tco_ax.to_str().unwrap(),
            tco_bin.to_str().unwrap(),
        ])
        .output()
        .expect("compile tco with --arm64");
    assert!(run_c.status.success());
    let c_txt = String::from_utf8_lossy(&run_c.stdout);
    assert!(c_txt.contains("ARM64 DIRECT OK"), "got {}", c_txt);

    let bytes = std::fs::read(&tco_bin).expect("read tco arm64");
    assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let ex = Command::new(&tco_bin).output().expect("exec tco arm64");
        assert!(ex.status.success());
        // sum(1..=100000) + 700 = 5000050000 + 700 = 5000050700
        assert!(
            String::from_utf8_lossy(&ex.stdout).contains("[Axiom ARM64 Direct] 5000050700"),
            "got: {}",
            String::from_utf8_lossy(&ex.stdout)
        );
    }

    let _ = std::fs::remove_file(&s1_bin);
    let _ = std::fs::remove_file(&tco_ax);
    let _ = std::fs::remove_file(&tco_bin);
}

#[test]
fn v16_self_hosted_compiler_direct_linux_x86_64_elf64_backend() {
    let m = load_workspace(Path::new("bootstrap/axiomc_self.ax"))
        .expect("load axiomc_self.ax")
        .merged;
    let stage1_bin = temp_path("axiom_v16_self_stage1");
    let built = compile_to_native(&m, &BTreeSet::new(), &stage1_bin, false)
        .expect("build self-hosted axiomc_self");

    let target_ax =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bootstrap/bootstrap_target.ax");
    let out_elf = temp_path("axiom_v16_self_target_x64.elf");
    let comp = Command::new(&built.bin_path)
        .args([
            "--x86_64",
            target_ax.to_str().unwrap(),
            out_elf.to_str().unwrap(),
        ])
        .output()
        .expect("run axiomc_self --x86_64");
    assert!(
        comp.status.success(),
        "axiomc_self --x86_64 failed:\n{}",
        String::from_utf8_lossy(&comp.stdout)
    );
    let comp_out = String::from_utf8_lossy(&comp.stdout);
    assert!(
        comp_out.contains("[axiomc-self] X86_64 DIRECT OK"),
        "expected self-hosted X86_64 DIRECT OK:\n{}",
        comp_out
    );

    let elf = std::fs::read(&out_elf).expect("read self-hosted x86_64 ELF64");
    assert!(elf.len() > 256 && &elf[0..4] == b"\x7fELF" && elf[4] == 2 && elf[18] == 62);

    // On Linux x86_64 (live on GitHub Actions ubuntu-latest!), EXECUTE the self-hosted 869-byte ELF64!
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let ex = Command::new(&out_elf)
            .output()
            .expect("exec self-hosted x86_64 ELF64");
        assert!(
            ex.status.success(),
            "self-hosted x86_64 ELF64 failed: {:?}",
            ex.status
        );
        let stdout = String::from_utf8_lossy(&ex.stdout);
        assert!(
            stdout.contains("[Axiom x86_64 Self] 3635586"),
            "unexpected self-hosted x86_64 ELF64 stdout:\n{}",
            stdout
        );
    }

    let _ = std::fs::remove_file(&built.bin_path);
    let _ = std::fs::remove_file(&out_elf);
}

#[test]
fn v18_self_hosted_compiler_compiles_comptime_traits_and_vec_natively() {
    let m = load_workspace(Path::new("bootstrap/axiomc_self.ax"))
        .expect("load axiomc_self.ax")
        .merged;
    let stage1_bin = temp_path("axiom_v18_self_stage1");
    let built = compile_to_native(&m, &BTreeSet::new(), &stage1_bin, false)
        .expect("build modernized axiomc_self");

    let prog_src = r#"module v18_self_modern

trait Scorer {
    fn boost(self, extra: u64) -> u64;
}

impl Scorer for u64 {
    fn boost(self, extra: u64) -> u64 {
        self * 2 + extra
    }
}

fn main() -> u64 {
    let ct: u64 = comptime(100 * 6 + 42);
    let base: u64 = 15;
    let tr = base.boost(7);
    let mut v: Vec<u64> = [];
    v.push(10);
    v.push(20);
    v.push(30);
    let vs = v.wrapping_sum() + v.len();
    let mut mp = Map<u64, u64>.new();
    mp[7] = 500;
    let mv = mp.get_or(7, 0) + mp.len();
    ct + tr + vs + mv
}
"#;
    let prog_ax = temp_path("axiom_v18_self_modern.ax");
    let out_ll = temp_path("axiom_v18_self_modern.ll");
    let out_bin = temp_path("axiom_v18_self_modern_bin");
    std::fs::write(&prog_ax, prog_src).expect("write modern prog");

    let comp = Command::new(&built.bin_path)
        .args([prog_ax.to_str().unwrap(), out_ll.to_str().unwrap()])
        .output()
        .expect("run modernized axiomc_self");
    assert!(
        comp.status.success(),
        "modernized axiomc_self failed:\n{}",
        String::from_utf8_lossy(&comp.stdout)
    );

    // Verify `comptime(100 * 6 + 42)` was folded directly to constant `642` in the LLVM IR!
    let ir = std::fs::read_to_string(&out_ll).expect("read self-compiled IR");
    assert!(
        ir.contains("add i64 0, 642"),
        "expected self-hosted comptime constant 642 in IR:\n{}",
        ir
    );
    assert!(
        ir.contains("@s1_impl_u64_boost"),
        "expected self-hosted static trait dispatch @s1_impl_u64_boost in IR:\n{}",
        ir
    );

    link_llvm_ir_with_runtime(&out_ll, &out_bin).expect("link self-compiled modern binary");
    let ex = Command::new(&out_bin)
        .output()
        .expect("exec self-compiled modern binary");
    assert!(ex.status.success());
    let stdout = String::from_utf8_lossy(&ex.stdout);
    // 642 + (15*2+7=37) + (60+3=63) + (500+1=501) = 1243!
    assert!(
        stdout.contains("[Axiom Stage-1 Native] 1243"),
        "expected [Axiom Stage-1 Native] 1243 from self-hosted comptime+trait+Vec+Map:\n{}",
        stdout
    );
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn stage2_arm64_asm_self_hosting_bootstrap_converges_bit_for_bit() {
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(
        !rep.tier0.has_errors(),
        "axiomc_self.ax Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let tmp = temp_folder();
    let stage1_bin = tmp.join("axiom_asm_stage1");
    let stage2_s = tmp.join("axiom_asm_stage2.s");
    let stage2_o = tmp.join("axiom_asm_stage2.o");
    let stage2_bin = tmp.join("axiom_asm_stage2");
    let stage3_s = tmp.join("axiom_asm_stage3.s");

    // Stage-0 -> Stage-1 using built-in ARM64 fast linker (ZERO LLVM!)
    axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
        .expect("Stage-0 fast-link axiomc_stage1");

    // Stage-1 -> Stage-2 native ARM64 assembly (`.s`)
    let s1 = Command::new(&stage1_bin)
        .args([
            "--asm-arm64",
            self_path.to_str().unwrap(),
            stage2_s.to_str().unwrap(),
        ])
        .output()
        .expect("run stage1 --asm-arm64");
    assert!(
        s1.status.success(),
        "Stage-1 --asm-arm64 failed:\n{}{}",
        String::from_utf8_lossy(&s1.stdout),
        String::from_utf8_lossy(&s1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&s1.stdout).contains("[axiomc-self] ARM64 ASM OK"),
        "unexpected Stage-1 stdout: {}",
        String::from_utf8_lossy(&s1.stdout)
    );

    // Assemble & link stage2.s with system `as` + cached C runtime archive (ZERO LLVM!)
    let as_res = Command::new("as")
        .args([stage2_s.to_str().unwrap(), "-o", stage2_o.to_str().unwrap()])
        .output()
        .expect("assemble stage2.s");
    assert!(
        as_res.status.success(),
        "as failed:\n{}",
        String::from_utf8_lossy(&as_res.stderr)
    );
    let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("runtime archive");
    let cc_res = Command::new("cc")
        .args([
            stage2_o.to_str().unwrap(),
            rt_archive.to_str().unwrap(),
            "-Wl,-dead_strip",
            "-o",
            stage2_bin.to_str().unwrap(),
        ])
        .output()
        .expect("link stage2");
    assert!(
        cc_res.status.success(),
        "cc failed:\n{}",
        String::from_utf8_lossy(&cc_res.stderr)
    );

    // Stage-2 (compiled purely via ARM64 assembly) compiles itself -> stage3.s
    let s2 = Command::new(&stage2_bin)
        .args([
            "--asm-arm64",
            self_path.to_str().unwrap(),
            stage3_s.to_str().unwrap(),
        ])
        .output()
        .expect("run stage2 --asm-arm64");
    assert!(
        s2.status.success(),
        "Stage-2 --asm-arm64 failed:\n{}{}",
        String::from_utf8_lossy(&s2.stdout),
        String::from_utf8_lossy(&s2.stderr)
    );

    let bytes2 = std::fs::read(&stage2_s).expect("read stage2.s");
    let bytes3 = std::fs::read(&stage3_s).expect("read stage3.s");
    assert!(bytes2.len() > 1_000_000, "unexpectedly small stage2.s");
    assert_eq!(
        sha256_hex(&bytes2),
        sha256_hex(&bytes3),
        "ARM64 assembly fixed-point SHA-256 mismatch!"
    );
    assert_eq!(
        bytes2, bytes3,
        "stage2.s and stage3.s must be byte-identical"
    );

    // Stage-2 verifies its own contracts and compiles real multi-file + target programs to native ARM64 asm!
    let verify = Command::new(&stage2_bin)
        .args(["--verify-only", self_path.to_str().unwrap()])
        .output()
        .expect("run stage2 --verify-only");
    assert!(
        verify.status.success(),
        "stage2 --verify-only failed:\n{}",
        String::from_utf8_lossy(&verify.stdout)
    );

    for (src, expected) in [
        (
            "examples/bootstrap/bootstrap_target.ax",
            "[Axiom Stage-1 Native] 3635586",
        ),
        (
            "examples/bootstrap_multifile/app_main.ax",
            "[Axiom Stage-1 Native] 400",
        ),
        ("examples/ledger/edge.ax", "[Axiom Stage-1 Native] 42"),
        (
            "examples/systems/silicon_10m_gpu.ax",
            "[Axiom Stage-1 Native] 100000060000000",
        ),
        (
            "examples/systems/soa_perf_bench.ax",
            "[Axiom Stage-1 Native] 500014500000",
        ),
    ] {
        let ex_s = tmp.join("ex.s");
        let ex_o = tmp.join("ex.o");
        let ex_bin = tmp.join("ex_bin");
        let c = Command::new(&stage2_bin)
            .args(["--asm-arm64", src, ex_s.to_str().unwrap()])
            .output()
            .expect("compile example via --asm-arm64");
        assert!(
            c.status.success(),
            "failed compiling {src}:\n{}",
            String::from_utf8_lossy(&c.stdout)
        );
        let a = Command::new("as")
            .args([ex_s.to_str().unwrap(), "-o", ex_o.to_str().unwrap()])
            .output()
            .expect("as example");
        assert!(
            a.status.success(),
            "as {src}: {}",
            String::from_utf8_lossy(&a.stderr)
        );
        let l = Command::new("cc")
            .args([
                ex_o.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-Wl,-dead_strip",
                "-o",
                ex_bin.to_str().unwrap(),
            ])
            .output()
            .expect("cc example");
        assert!(
            l.status.success(),
            "cc {src}: {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let r = Command::new(&ex_bin).output().expect("run example");
        assert!(r.status.success(), "run {src} failed");
        let out = String::from_utf8_lossy(&r.stdout);
        assert!(
            out.contains(expected),
            "{src}: expected `{expected}`, got:\n{out}"
        );
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn stage2_arm64_obj_self_hosting_bootstrap_converges_bit_for_bit() {
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(
        !rep.tier0.has_errors(),
        "axiomc_self.ax Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let tmp = temp_folder();
    let stage1_bin = tmp.join("axiom_obj_stage1");
    let stage2_o = tmp.join("axiom_obj_stage2.o");
    let stage2_bin = tmp.join("axiom_obj_stage2");
    let stage3_o = tmp.join("axiom_obj_stage3.o");

    // Stage-0 -> Stage-1 using built-in ARM64 fast linker (ZERO LLVM!)
    axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
        .expect("Stage-0 fast-link axiomc_stage1");

    // Stage-1 -> Stage-2 direct Mach-O `.o` (ZERO LLVM, ZERO `/usr/bin/as`!)
    let s1 = Command::new(&stage1_bin)
        .args([
            "--obj-arm64",
            self_path.to_str().unwrap(),
            stage2_o.to_str().unwrap(),
        ])
        .output()
        .expect("run stage1 --obj-arm64");
    assert!(
        s1.status.success(),
        "Stage-1 --obj-arm64 failed:\n{}{}",
        String::from_utf8_lossy(&s1.stdout),
        String::from_utf8_lossy(&s1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&s1.stdout).contains("[axiomc-self] ARM64 OBJ OK"),
        "unexpected Stage-1 stdout: {}",
        String::from_utf8_lossy(&s1.stdout)
    );

    // Link stage2.o directly with cached C runtime archive (ZERO LLVM, ZERO `as`!)
    let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("runtime archive");
    let cc_res = Command::new("cc")
        .args([
            stage2_o.to_str().unwrap(),
            rt_archive.to_str().unwrap(),
            "-Wl,-dead_strip",
            "-o",
            stage2_bin.to_str().unwrap(),
        ])
        .output()
        .expect("link stage2.o");
    assert!(
        cc_res.status.success(),
        "cc failed on self-emitted Mach-O .o:\n{}",
        String::from_utf8_lossy(&cc_res.stderr)
    );

    // Stage-2 compiles itself directly to stage3.o (ZERO LLVM, ZERO `as`!)
    let s2 = Command::new(&stage2_bin)
        .args([
            "--obj-arm64",
            self_path.to_str().unwrap(),
            stage3_o.to_str().unwrap(),
        ])
        .output()
        .expect("run stage2 --obj-arm64");
    assert!(
        s2.status.success(),
        "Stage-2 --obj-arm64 failed:\n{}{}",
        String::from_utf8_lossy(&s2.stdout),
        String::from_utf8_lossy(&s2.stderr)
    );

    let bytes2 = std::fs::read(&stage2_o).expect("read stage2.o");
    let bytes3 = std::fs::read(&stage3_o).expect("read stage3.o");
    assert!(bytes2.len() > 500_000, "unexpectedly small stage2.o");
    assert_eq!(&bytes2[0..4], &[0xCF, 0xFA, 0xED, 0xFE]); // MH_MAGIC_64
    assert_eq!(
        sha256_hex(&bytes2),
        sha256_hex(&bytes3),
        "Direct ARM64 Mach-O `.o` fixed-point SHA-256 mismatch!"
    );
    assert_eq!(
        bytes2, bytes3,
        "stage2.o and stage3.o must be byte-identical"
    );

    // Verify native `--test-obj-arm64` runner compiles & executes isolated tests!
    let test_ax = tmp.join("native_tests.ax");
    let test_o = tmp.join("native_tests.o");
    let test_bin = tmp.join("native_tests_bin");
    std::fs::write(
        &test_ax,
        "module native_tests\n\
         table Box { v: u64 }\n\
         test \"first\" { let _r = Box.insert(7); assert(Box.len() == 1); assert(Box[0].v == 7); }\n\
         test \"isolated\" { assert(Box.len() == 0); }\n",
    )
    .unwrap();
    let tc = Command::new(&stage2_bin)
        .args([
            "--test-obj-arm64",
            test_ax.to_str().unwrap(),
            test_o.to_str().unwrap(),
        ])
        .output()
        .expect("compile native tests");
    assert!(
        tc.status.success(),
        "stage2 --test-obj-arm64 failed:\n{}",
        String::from_utf8_lossy(&tc.stdout)
    );
    let tl = Command::new("cc")
        .args([
            test_o.to_str().unwrap(),
            rt_archive.to_str().unwrap(),
            "-Wl,-dead_strip",
            "-o",
            test_bin.to_str().unwrap(),
        ])
        .output()
        .expect("link native tests");
    assert!(
        tl.status.success(),
        "link native tests failed:\n{}",
        String::from_utf8_lossy(&tl.stderr)
    );
    let tr = Command::new(&test_bin).output().expect("run native tests");
    assert!(tr.status.success(), "native test binary failed");
    let tout = String::from_utf8_lossy(&tr.stdout);
    assert!(
        tout.contains("PASS first")
            && tout.contains("PASS isolated")
            && tout.contains("test result: 2 passed; 0 failed"),
        "unexpected native test output:\n{tout}"
    );

    // Stage-2 compiles flagship examples directly to Mach-O `.o` (ZERO LLVM, ZERO `as`!)
    for (src, expected) in [
        (
            "examples/bootstrap/bootstrap_target.ax",
            "[Axiom Stage-1 Native] 3635586",
        ),
        (
            "examples/bootstrap_multifile/app_main.ax",
            "[Axiom Stage-1 Native] 400",
        ),
        ("examples/ledger/edge.ax", "[Axiom Stage-1 Native] 42"),
        (
            "examples/systems/silicon_10m_gpu.ax",
            "[Axiom Stage-1 Native] 100000060000000",
        ),
        (
            "examples/systems/soa_perf_bench.ax",
            "[Axiom Stage-1 Native] 500014500000",
        ),
    ] {
        let ex_o = tmp.join("ex_obj.o");
        let ex_bin = tmp.join("ex_obj_bin");
        let c = Command::new(&stage2_bin)
            .args(["--obj-arm64", src, ex_o.to_str().unwrap()])
            .output()
            .expect("compile example via --obj-arm64");
        assert!(
            c.status.success(),
            "failed compiling {src}:\n{}",
            String::from_utf8_lossy(&c.stdout)
        );
        let l = Command::new("cc")
            .args([
                ex_o.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-Wl,-dead_strip",
                "-o",
                ex_bin.to_str().unwrap(),
            ])
            .output()
            .expect("cc example");
        assert!(
            l.status.success(),
            "cc {src}: {}",
            String::from_utf8_lossy(&l.stderr)
        );
        let r = Command::new(&ex_bin).output().expect("run example");
        assert!(r.status.success(), "run {src} failed");
        let out = String::from_utf8_lossy(&r.stdout);
        assert!(
            out.contains(expected),
            "{src}: expected `{expected}`, got:\n{out}"
        );
    }

    // Verify pure-Axiom single-binary developer & AI agent tools (repo-map, context-pack, slice, fmt, fix, mcp)!
    let rmap = Command::new(&stage2_bin)
        .args(["repo-map", "examples/pure_core.ax", "--json"])
        .output()
        .expect("stage2 repo-map");
    assert!(rmap.status.success());
    let rmap_json: serde_json::Value =
        serde_json::from_slice(&rmap.stdout).expect("valid repo-map JSON");
    assert_eq!(rmap_json["files"].as_array().map(|a| a.len()), Some(1));

    let cpack = Command::new(&stage2_bin)
        .args([
            "context-pack",
            "examples/bootstrap/bootstrap_target.ax",
            "--focus",
            "main",
            "--json",
        ])
        .output()
        .expect("stage2 context-pack");
    assert!(cpack.status.success());
    let cpack_json: serde_json::Value =
        serde_json::from_slice(&cpack.stdout).expect("valid context-pack JSON");
    assert_eq!(cpack_json["focus"], "main");
    assert!(
        cpack_json["neighbors"]
            .as_array()
            .is_some_and(|a| a.len() >= 3)
    );

    let sl = Command::new(&stage2_bin)
        .args([
            "slice",
            "examples/bootstrap/bootstrap_target.ax",
            "main",
            "--json",
        ])
        .output()
        .expect("stage2 slice");
    assert!(sl.status.success());
    let sl_json: serde_json::Value = serde_json::from_slice(&sl.stdout).expect("valid slice JSON");
    assert!(sl_json["slice"].as_array().is_some_and(|a| a.len() >= 4));

    let mut mcp_child = Command::new(&stage2_bin)
        .arg("mcp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn stage2 mcp");
    {
        use std::io::Write;
        let stdin = mcp_child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{}}}}"
        )
        .unwrap();
        writeln!(
            stdin,
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}}"
        )
        .unwrap();
    }
    let mcp_out = mcp_child.wait_with_output().expect("mcp output");
    assert!(mcp_out.status.success());
    let mcp_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid MCP JSON-RPC line"))
        .collect();
    assert_eq!(mcp_lines.len(), 2);
    assert_eq!(mcp_lines[0]["id"], 1);
    assert_eq!(mcp_lines[1]["id"], 2);
}

#[test]
fn stage2_x86_64_asm_self_hosting_backend_converges_and_assembles() {
    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    let rep = acp::analyze_module(&ws.merged);
    assert!(
        !rep.tier0.has_errors(),
        "axiomc_self.ax Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let tmp = temp_folder();
    let stage1_bin = tmp.join("axiom_x64_stage1");
    let linux_s1 = tmp.join("axiom_x64_linux_s1.s");
    let linux_o = tmp.join("axiom_x64_linux.o");

    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
            .expect("Stage-0 fast-link arm64");
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        axiom::backend::codegen_x86_64::compile_to_x86_64_fast_linked(&ws.merged, &stage1_bin)
            .expect("Stage-0 fast-link x86_64");
    } else {
        compile_to_native(&ws.merged, &BTreeSet::new(), &stage1_bin, false)
            .expect("Stage-0 compile");
    }

    // Emit full self-hosting compiler as Linux System V AMD64 ELF64 assembly (`--asm-x86_64`).
    let x64_gen = Command::new(&stage1_bin)
        .args([
            "--asm-x86_64",
            self_path.to_str().unwrap(),
            linux_s1.to_str().unwrap(),
        ])
        .output()
        .expect("run stage1 --asm-x86_64");
    assert!(
        x64_gen.status.success(),
        "Stage-1 --asm-x86_64 failed:\n{}{}",
        String::from_utf8_lossy(&x64_gen.stdout),
        String::from_utf8_lossy(&x64_gen.stderr)
    );
    assert!(
        String::from_utf8_lossy(&x64_gen.stdout).contains("[axiomc-self] X86_64 ASM OK"),
        "unexpected --asm-x86_64 stdout: {}",
        String::from_utf8_lossy(&x64_gen.stdout)
    );
    let linux_asm = std::fs::read(&linux_s1).expect("read linux x86_64 asm");
    assert!(linux_asm.len() > 1_000_000, "unexpectedly small x86_64 asm");
    let asm_head = String::from_utf8_lossy(&linux_asm[..256]);
    assert!(asm_head.contains(".intel_syntax noprefix"));

    // Cross-assemble into a genuine Linux ELF64 x86-64 relocatable object when clang supports it.
    let xasm = Command::new("clang")
        .args([
            "--target=x86_64-unknown-linux-gnu",
            "-c",
            linux_s1.to_str().unwrap(),
            "-o",
            linux_o.to_str().unwrap(),
        ])
        .output();
    if let Ok(res) = xasm {
        assert!(
            res.status.success(),
            "clang x86_64-unknown-linux-gnu failed:\n{}",
            String::from_utf8_lossy(&res.stderr)
        );
        let elf = std::fs::read(&linux_o).expect("read linux x86_64 .o");
        assert!(elf.len() > 200_000 && &elf[0..4] == b"\x7fELF" && elf[4] == 2 && elf[18] == 62);
    }

    // Also emit Linux x86_64 ELF64 `.o` directly in pure Axiom (`--obj-x86_64`, ZERO LLVM, ZERO `as`!).
    let direct_o = tmp.join("axiom_x64_direct.o");
    let obj_gen = Command::new(&stage1_bin)
        .args([
            "--obj-x86_64",
            self_path.to_str().unwrap(),
            direct_o.to_str().unwrap(),
        ])
        .output()
        .expect("run stage1 --obj-x86_64");
    assert!(
        obj_gen.status.success(),
        "Stage-1 --obj-x86_64 failed:\n{}{}",
        String::from_utf8_lossy(&obj_gen.stdout),
        String::from_utf8_lossy(&obj_gen.stderr)
    );
    assert!(
        String::from_utf8_lossy(&obj_gen.stdout).contains("[axiomc-self] X86_64 OBJ OK"),
        "unexpected --obj-x86_64 stdout: {}",
        String::from_utf8_lossy(&obj_gen.stdout)
    );
    let direct_elf = std::fs::read(&direct_o).expect("read direct x86_64 ELF64 .o");
    assert!(
        direct_elf.len() > 500_000
            && &direct_elf[0..4] == b"\x7fELF"
            && direct_elf[4] == 2
            && direct_elf[16] == 1
            && direct_elf[18] == 62,
        "invalid direct ELF64 relocatable header"
    );

    // On Linux x86_64, link our direct `.o` with ZERO `as` & execute Stage-2 to prove bit-for-bit fixed point!
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let stage2_bin = tmp.join("axiom_x64_stage2");
        let direct_o3 = tmp.join("axiom_x64_direct_s3.o");
        let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("runtime archive");
        let cc_res = Command::new("cc")
            .args([
                direct_o.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-Wl,--gc-sections",
                "-pthread",
                "-lm",
                "-o",
                stage2_bin.to_str().unwrap(),
            ])
            .output()
            .expect("link linux x86_64 direct stage2");
        assert!(
            cc_res.status.success(),
            "cc failed on direct ELF64 .o:\n{}",
            String::from_utf8_lossy(&cc_res.stderr)
        );
        let s2 = Command::new(&stage2_bin)
            .args([
                "--obj-x86_64",
                self_path.to_str().unwrap(),
                direct_o3.to_str().unwrap(),
            ])
            .output()
            .expect("run linux x86_64 stage2 --obj-x86_64");
        assert!(s2.status.success());
        let bytes3 = std::fs::read(&direct_o3).expect("read stage3 direct x86_64 .o");
        assert_eq!(
            direct_elf, bytes3,
            "Linux x86_64 direct ELF64 .o fixed-point mismatch!"
        );
    }

    // On macOS, also verify Darwin x86_64 assembly (`--asm-x86_64-darwin`) assembles cleanly.
    #[cfg(target_os = "macos")]
    {
        let darwin_s = tmp.join("axiom_x64_darwin.s");
        let darwin_o = tmp.join("axiom_x64_darwin.o");
        let dg = Command::new(&stage1_bin)
            .args([
                "--asm-x86_64-darwin",
                self_path.to_str().unwrap(),
                darwin_s.to_str().unwrap(),
            ])
            .output()
            .expect("run stage1 --asm-x86_64-darwin");
        assert!(dg.status.success());
        let da = Command::new("clang")
            .args([
                "-arch",
                "x86_64",
                "-c",
                darwin_s.to_str().unwrap(),
                "-o",
                darwin_o.to_str().unwrap(),
            ])
            .output()
            .expect("assemble darwin x86_64");
        assert!(
            da.status.success(),
            "clang -arch x86_64 failed:\n{}",
            String::from_utf8_lossy(&da.stderr)
        );
    }
}

#[test]
fn v34_self_hosted_f64_multi_generics_lsp_and_agent_cli() {
    use std::process::Stdio;

    let self_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("bootstrap/axiomc_self.ax");
    let loaded = load_workspace(&self_path).expect("load 23-module axiomc_self.ax");
    let tmp_dir = temp_path("v34_self_f64_lsp");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create v34 tmpdir");
    let stage1_bin = tmp_dir.join("axiomc_v34");
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&loaded.merged, &stage1_bin)
            .expect("Stage-0 fast-link arm64");
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        axiom::backend::codegen_x86_64::compile_to_x86_64_fast_linked(&loaded.merged, &stage1_bin)
            .expect("Stage-0 fast-link x86_64");
    } else {
        compile_to_native(&loaded.merged, &BTreeSet::new(), &stage1_bin, false)
            .expect("build Stage-1 axiomc_self");
    }

    // 1. Native IEEE-754 f64 + 4-type-parameter generics on LLVM + direct .o (ARM64 & x86_64)
    let prog_src = r#"module v34_f64_generics
table Acc { val: f64 }
struct Vec2 { x: f64, y: f64 }

fn compare(a: f64, b: f64) -> u64 {
    let mut bits: u64 = 0;
    if a == b { bits |= 1; }
    if a != b { bits |= 2; }
    if a < b  { bits |= 4; }
    if a <= b { bits |= 8; }
    if a > b  { bits |= 16; }
    if a >= b { bits |= 32; }
    bits
}

fn cases(z: f64, tiny: f64) -> u64 {
    let inf = 1.0 / z;
    let nan = z / z;
    compare(z, tiny)
        | (compare(tiny, z) << 8)
        | (compare(z, -z) << 16)
        | (compare(inf, inf) << 24)
        | (compare(-inf, -inf) << 32)
        | (compare(nan, z) << 40)
        | (compare(z, nan) << 48)
        | (compare(nan, nan) << 56)
}

fn pick3<A, B, C, D>(a: A, b: B, c: C, d: D) -> C {
    let out: C = c;
    out
}

fn second<A, B>(a: A, b: B) -> B { b }
fn swap_second<X, Y>(x: X, y: Y) -> X { second(y, x) }

fn main() -> u64 uses { Acc, Console } {
    let mask = cases(0.0, 0.0000000000005);
    let big: f64 = 9223372036854775809 * 1.0;
    let neg: f64 = -3 * 1.0;
    let p = new Vec2 { x: 1.5e1, y: -2.5 };
    let k = Acc.insert(p.x + p.y);
    Acc[k].val += 0.5;
    Acc[k].val *= 2.0;
    Acc[k].val /= 4.0;
    let s = pick3(1, true, "quad", 2.5);
    let f = pick3("a", -7, 3.25, false);
    let sw = swap_second(mask, f);
    let ok = big == 9223372036854775808.0 && neg == -3.0 && Acc[k].val == 6.5
        && s == "quad" && f == 3.25 && f"{Acc[k].val}" == "6.5";
    Console.print(s, neg, Acc[k].val, ok);
    if ok { sw } else { 0 }
}
"#;
    let prog_ax = tmp_dir.join("v34_f64_generics.ax");
    std::fs::write(&prog_ax, prog_src).expect("write v34 prog");
    let expected_mask = u64::from_le_bytes([
        2 | 4 | 8,
        2 | 16 | 32,
        1 | 8 | 32,
        1 | 8 | 32,
        1 | 8 | 32,
        2,
        2,
        2,
    ]);

    // Emit and verify Linux x86_64 ELF64 `.o` directly (works on every host OS).
    let x64_o = tmp_dir.join("v34_x64.o");
    let x64_gen = Command::new(&stage1_bin)
        .args([
            "--obj-x86_64",
            prog_ax.to_str().unwrap(),
            x64_o.to_str().unwrap(),
        ])
        .output()
        .expect("run --obj-x86_64 on f64+generics");
    assert!(
        x64_gen.status.success(),
        "--obj-x86_64 failed:\n{}{}",
        String::from_utf8_lossy(&x64_gen.stdout),
        String::from_utf8_lossy(&x64_gen.stderr)
    );
    let x64_bytes = std::fs::read(&x64_o).expect("read v34 x64 .o");
    assert!(x64_bytes.len() > 2000 && &x64_bytes[0..4] == b"\x7fELF" && x64_bytes[18] == 62);

    // Emit and verify native host direct `.o` AND execute live!
    let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("runtime archive");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let a64_o = tmp_dir.join("v34_a64.o");
        let a64_bin = tmp_dir.join("v34_a64");
        let g = Command::new(&stage1_bin)
            .args([
                "--obj-arm64",
                prog_ax.to_str().unwrap(),
                a64_o.to_str().unwrap(),
            ])
            .output()
            .expect("run --obj-arm64");
        assert!(
            g.status.success(),
            "--obj-arm64 failed:\n{}{}",
            String::from_utf8_lossy(&g.stdout),
            String::from_utf8_lossy(&g.stderr)
        );
        let lk = Command::new("cc")
            .args([
                a64_o.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-Wl,-dead_strip",
                "-lm",
                "-o",
                a64_bin.to_str().unwrap(),
            ])
            .output()
            .expect("link a64 v34");
        assert!(
            lk.status.success(),
            "link a64 failed: {}",
            String::from_utf8_lossy(&lk.stderr)
        );
        let ex = Command::new(&a64_bin).output().expect("exec a64 v34");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        assert!(
            out.contains("quad -3 6.5 true")
                && out.contains(&format!("[Axiom Stage-1 Native] {expected_mask}")),
            "unexpected ARM64 f64+generics output:\n{out}"
        );
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let x64_bin = tmp_dir.join("v34_x64");
        let lk = Command::new("cc")
            .args([
                x64_o.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-Wl,--gc-sections",
                "-pthread",
                "-lm",
                "-o",
                x64_bin.to_str().unwrap(),
            ])
            .output()
            .expect("link x64 v34");
        assert!(
            lk.status.success(),
            "link x64 failed: {}",
            String::from_utf8_lossy(&lk.stderr)
        );
        let ex = Command::new(&x64_bin).output().expect("exec x64 v34");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        assert!(
            out.contains("quad -3 6.5 true")
                && out.contains(&format!("[Axiom Stage-1 Native] {expected_mask}")),
            "unexpected x86_64 f64+generics output:\n{out}"
        );
    }

    // 2. Pure-Axiom CLI tools: check --json, impact --json, doc --json, init + pkg check --json, 9-tool MCP
    let chk = Command::new(&stage1_bin)
        .args(["check", prog_ax.to_str().unwrap(), "--json"])
        .output()
        .expect("check --json");
    assert!(chk.status.success());
    let chk_json: serde_json::Value =
        serde_json::from_slice(&chk.stdout).expect("valid check --json");
    assert_eq!(chk_json["status"], "ok");

    let imp = Command::new(&stage1_bin)
        .args(["impact", prog_ax.to_str().unwrap(), "compare", "--json"])
        .output()
        .expect("impact --json");
    assert!(imp.status.success());
    let imp_json: serde_json::Value =
        serde_json::from_slice(&imp.stdout).expect("valid impact --json");
    assert!(
        imp_json["impacted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["sig"].as_str().unwrap_or("").contains("fn cases"))
    );

    let doc = Command::new(&stage1_bin)
        .args(["doc", prog_ax.to_str().unwrap(), "--json"])
        .output()
        .expect("doc --json");
    assert!(doc.status.success());
    let doc_json: serde_json::Value =
        serde_json::from_slice(&doc.stdout).expect("valid doc --json");
    assert!(!doc_json["docs"].as_array().unwrap().is_empty());

    let pkg_dir = tmp_dir.join("sample_pkg");
    let init = Command::new(&stage1_bin)
        .args(["init", pkg_dir.to_str().unwrap(), "--name", "sample_pkg"])
        .output()
        .expect("axiomc init");
    assert!(init.status.success());
    let pkg = Command::new(&stage1_bin)
        .args(["pkg", "check", pkg_dir.to_str().unwrap(), "--json"])
        .output()
        .expect("axiomc pkg check");
    assert!(pkg.status.success());
    let pkg_json: serde_json::Value =
        serde_json::from_slice(&pkg.stdout).expect("valid pkg check --json");
    assert_eq!(pkg_json["has_manifest"], true);
    assert_eq!(pkg_json["ax_files"], 1);

    // 3. Pure-Axiom 9-tool MCP JSON-RPC 2.0 server
    let mut mcp = Command::new(&stage1_bin)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn axiomc mcp");
    {
        use std::io::Write;
        let stdin = mcp.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
    }
    let mcp_out = mcp.wait_with_output().expect("mcp output");
    assert!(mcp_out.status.success());
    let mcp_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid mcp json"))
        .collect();
    assert_eq!(mcp_lines.len(), 2);
    assert_eq!(
        mcp_lines[1]["result"]["tools"].as_array().unwrap().len(),
        17
    );

    // 4. Pure-Axiom LSP 3.17 stdio server (Content-Length framing)
    let mut lsp = Command::new(&stage1_bin)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn axiomc lsp");
    {
        use std::io::Write;
        let stdin = lsp.stdin.as_mut().unwrap();
        let uri = format!("file://{}", prog_ax.display());
        let doc_text = serde_json::to_string(prog_src).unwrap();
        let frames = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#
                .to_string(),
            format!(
                r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"axiom","version":1,"text":{doc_text}}}}}}}"#
            ),
            format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol","params":{{"textDocument":{{"uri":"{uri}"}}}}}}"#
            ),
            r#"{"jsonrpc":"2.0","id":3,"method":"shutdown","params":null}"#.to_string(),
            r#"{"jsonrpc":"2.0","method":"exit","params":null}"#.to_string(),
        ];
        for body in frames {
            write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        }
    }
    let lsp_out = lsp.wait_with_output().expect("lsp output");
    assert!(lsp_out.status.success());
    let lsp_text = String::from_utf8_lossy(&lsp_out.stdout);
    assert!(
        lsp_text.contains("Content-Length:")
            && lsp_text.contains("axiomc-lsp")
            && lsp_text.contains("publishDiagnostics")
            && lsp_text.contains("compare"),
        "unexpected LSP stdout:\n{lsp_text}"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn v35_self_hosted_tuples_closures_concurrency_effects_and_tooling() {
    use std::process::{Command, Stdio};

    let tmp_dir = temp_folder();
    let stage1_bin = tmp_dir.join("axiomc_v35_s1");
    let prog_ax = tmp_dir.join("v35_full.ax");

    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
        .expect("compile stage1 fast-linked arm64");
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    axiom::backend::codegen_llvm::compile_to_native(&ws.merged, &stage1_bin, false)
        .expect("compile stage1 llvm");

    let prog_src = r#"module v35_full

import std_collections;
import std_compact;
import std_tokenizer;

type Score = f64;

struct Pair<A, B> {
    first: A,
    second: B,
}

trait Area {
    fn area(self) -> u64;
}

struct Rect {
    w: u64,
    h: u64,
}

impl Area for Rect {
    fn area(self) -> u64 {
        self.w * self.h
    }
}

effect KeyValue {
    fn get(k: u64) -> u64;
    fn put(k: u64, v: u64) -> u64;
}

fn bump_key(k: u64) -> u64
    uses { KeyValue }
{
    let cur = KeyValue.get(k);
    KeyValue.put(k, cur + 1)
}

fn swap(p: (u64, f64)) -> (f64, u64) {
    (p.1, p.0)
}

fn apply(f: fn(u64) -> u64, x: u64) -> u64 {
    f(x)
}

fn opt_chain(x: Option<u64>) -> Option<u64> {
    let v = x?;
    Some(v + 5)
}

fn main() -> u64
    uses { Console, Task }
{
    let pair = new Pair<u64, f64> { first: 10, second: 2.5 };
    let sc: Score = pair.second * 2.0;
    let rect = new Rect { w: 6, h: 7 };

    let mut heap = MinHeap.new();
    heap.push(30);
    heap.push(10);
    heap.push(20);
    let hmin = heap.pop().unwrap_or(0);

    let mut vf: Vec<f64> = [];
    vf.push(1.25);
    vf.push(2.75);
    let mut mf = Map<str, f64>.new();
    mf["pi"] = 3.5;

    let mut tok = Tokenizer.new();
    let _tid = tok.add_token("sun");
    let _tid2 = tok.add_token("rise");
    let ids = tok.encode("sunrisesun");
    let decoded = tok.decode(ids);

    let (a, b) = swap((7, 3.5));
    let k = 10;
    let shift = |x| x + k;
    let dbl = |x| x * 2;
    let cb = apply(|x| x * 2 + 1, 20) + apply(dbl, 5);

    let eff = handle bump_key(7) with KeyValue {
        get(key) => key * 10,
        put(key, val) => val + 1,
    };

    let ch_u = Channel.new();
    let ch_f = Channel<f64>.new();
    spawn {
        ch_u.send(15);
        ch_u.send(25);
    }
    spawn {
        ch_f.send(1.5);
        ch_f.send(2.5);
    }
    Task.join_all();
    let csum = ch_u.recv() + ch_u.recv();
    let fsum = ch_f.recv() + ch_f.recv();

    let o = opt_chain(Some(37)).unwrap_or(0);
    let s = "  Axiom  ".trim().to_lower();
    Console.print(f"{sc} {rect.area()} {hmin} {vf[0] + vf[1]} {mf[\"pi\"]} {decoded} {a} {b} {shift(32)} {cb} {eff} {csum} {fsum} {o} {s}");
    rect.area() + hmin + eff + csum + o
}
"#;
    std::fs::write(&prog_ax, prog_src).expect("write v35_full.ax");

    // 1. Direct ARM64 Mach-O .o + execution on Apple Silicon
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let obj_p = tmp_dir.join("v35_arm64.o");
        let bin_p = tmp_dir.join("v35_arm64_bin");
        let out_c = Command::new(&stage1_bin)
            .args([
                "--obj-arm64",
                prog_ax.to_str().unwrap(),
                obj_p.to_str().unwrap(),
            ])
            .output()
            .expect("compile v35 --obj-arm64");
        assert!(
            out_c.status.success(),
            "v35 --obj-arm64 failed:\n{}{}",
            String::from_utf8_lossy(&out_c.stdout),
            String::from_utf8_lossy(&out_c.stderr)
        );
        let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("rt archive");
        let lk = Command::new("cc")
            .args([
                obj_p.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-framework",
                "Metal",
                "-framework",
                "Foundation",
                "-lobjc",
                "-Wl,-dead_strip",
                "-o",
                bin_p.to_str().unwrap(),
            ])
            .output()
            .expect("link v35 arm64");
        assert!(
            lk.status.success(),
            "link v35 arm64 failed:\n{}",
            String::from_utf8_lossy(&lk.stderr)
        );
        let ex = Command::new(&bin_p).output().expect("exec v35 arm64");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        assert!(
            out.contains("5 42 10 4 3.5 sunrisesun 3.5 7 42 51 72 40 4 42 axiom")
                && out.contains("[Axiom Stage-1 Native] 206"),
            "unexpected ARM64 v35 output:\n{out}"
        );
    }

    // 2. Direct x86_64 ELF64 .o emission check
    {
        let x64_o = tmp_dir.join("v35_x64.o");
        let out_c = Command::new(&stage1_bin)
            .args([
                "--obj-x86_64",
                prog_ax.to_str().unwrap(),
                x64_o.to_str().unwrap(),
            ])
            .output()
            .expect("compile v35 --obj-x86_64");
        assert!(
            out_c.status.success(),
            "v35 --obj-x86_64 failed:\n{}{}",
            String::from_utf8_lossy(&out_c.stdout),
            String::from_utf8_lossy(&out_c.stderr)
        );
        let bytes = std::fs::read(&x64_o).expect("read x64 o");
        assert_eq!(&bytes[0..4], b"\x7fELF");
    }

    // 3. Pure-Axiom primer, explain, verified rename & LSP completion
    let pr = Command::new(&stage1_bin)
        .args(["primer", "--json"])
        .output()
        .expect("axiomc primer");
    assert!(pr.status.success());
    let pr_json: serde_json::Value = serde_json::from_slice(&pr.stdout).expect("primer json");
    assert!(
        pr_json["primer"]
            .as_str()
            .unwrap()
            .contains("Axiom Language Primer")
    );

    let ex = Command::new(&stage1_bin)
        .args(["explain", "SIGN_MISMATCH", "--json"])
        .output()
        .expect("axiomc explain");
    assert!(ex.status.success());
    let ex_json: serde_json::Value = serde_json::from_slice(&ex.stdout).expect("explain json");
    assert_eq!(ex_json["code"], "SIGN_MISMATCH");

    let ren_ax = tmp_dir.join("ren_demo.ax");
    std::fs::write(
        &ren_ax,
        "module ren_demo\n// keep calc_v in comment\nfn calc_v(x: u64) -> u64 { x + 1 }\nfn main() -> u64 { calc_v(41) }\n",
    )
    .expect("write ren_demo.ax");
    let ren = Command::new(&stage1_bin)
        .args([
            "rename",
            ren_ax.to_str().unwrap(),
            "calc_v",
            "compute_v",
            "--write",
            "--json",
        ])
        .output()
        .expect("axiomc rename");
    assert!(ren.status.success());
    let ren_json: serde_json::Value = serde_json::from_slice(&ren.stdout).expect("rename json");
    assert_eq!(ren_json["verified"], true);
    assert_eq!(ren_json["written"], true);
    assert_eq!(ren_json["occurrences"], 2);
    let ren_after = std::fs::read_to_string(&ren_ax).expect("read renamed");
    assert!(ren_after.contains("// keep calc_v in comment"));
    assert!(ren_after.contains("fn compute_v(x: u64)"));

    // 4. LSP 3.17 completionProvider + textDocument/completion
    let mut lsp = Command::new(&stage1_bin)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn axiomc lsp");
    {
        use std::io::Write;
        let stdin = lsp.stdin.as_mut().unwrap();
        let uri = format!("file://{}", ren_ax.display());
        let frames = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#
                .to_string(),
            format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":3,"character":22}}}}}}"#
            ),
            format!(
                r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":2,"character":20}},"context":{{"triggerCharacter":"."}}}}}}"#
            ),
            r#"{"jsonrpc":"2.0","id":4,"method":"shutdown","params":null}"#.to_string(),
            r#"{"jsonrpc":"2.0","method":"exit","params":null}"#.to_string(),
        ];
        for body in frames {
            write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        }
    }
    let lsp_out = lsp.wait_with_output().expect("lsp completion output");
    assert!(lsp_out.status.success());
    let lsp_text = String::from_utf8_lossy(&lsp_out.stdout);
    assert!(
        lsp_text.contains("completionProvider")
            && lsp_text.contains("compute_v")
            && lsp_text.contains("\"label\":\"push\""),
        "unexpected LSP completion stdout:\n{lsp_text}"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn v36_self_hosted_full_stdlib_aggregate_abi_holes_sim_fuzz_infer_specs() {
    use std::process::{Command, Stdio};

    let tmp_dir = temp_folder();
    let stage1_bin = tmp_dir.join("axiomc_v36_s1");

    let self_path = Path::new("bootstrap/axiomc_self.ax");
    let ws = load_workspace(self_path).expect("load axiomc_self.ax");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&ws.merged, &stage1_bin)
        .expect("compile stage1 fast-linked arm64");
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    axiom::backend::codegen_llvm::compile_to_native(&ws.merged, &stage1_bin, false)
        .expect("compile stage1 llvm");

    // 1. Verify ALL 14/14 stdlib modules pass --verify-only (100% stdlib coverage!)
    let stdlibs = [
        "std_bytes",
        "std_codec",
        "std_collections",
        "std_compact",
        "std_ffi",
        "std_gguf",
        "std_http",
        "std_json",
        "std_json_value",
        "std_kv",
        "std_math",
        "std_result",
        "std_tokenizer",
        "std_tuple",
    ];
    for mod_name in stdlibs {
        let p = tmp_dir.join(format!("use_{mod_name}.ax"));
        std::fs::write(
            &p,
            format!("module use_{mod_name}\nimport {mod_name};\nfn main() -> u64 {{ 0 }}\n"),
        )
        .unwrap();
        let chk = Command::new(&stage1_bin)
            .args(["--verify-only", p.to_str().unwrap()])
            .output()
            .expect("verify stdlib");
        assert!(
            chk.status.success(),
            "stdlib `{mod_name}` failed --verify-only:\n{}{}",
            String::from_utf8_lossy(&chk.stdout),
            String::from_utf8_lossy(&chk.stderr)
        );
    }

    // 2. Live execution of std_codec + std_math (18 Z3 proofs) + std_gguf + std_kv + Tensor +
    //    Option/Result combinators + hardened zero-LLVM aggregate ABI (payload enum, nested struct, owned Result?)
    let full_ax = tmp_dir.join("v36_full.ax");
    let full_src = r#"module v36_full

import std_bytes;
import std_codec;
import std_math;
import std_gguf;
import std_kv;
import std_result;
import std_tuple;

enum Shape {
    Circle { r: u64 },
    Box { w: u64, h: u64 },
}

struct Metrics {
    tag: i64,
    weight: f64,
    opt: Option<u64>,
    sh: Shape,
}

fn shape_score(s: Shape) -> u64 {
    match s {
        Shape.Circle as c => c.r * 3,
        Shape.Box as b => b.w * b.h,
    }
}

fn make_metrics(w: u64) -> Metrics {
    new Metrics {
        tag: -5,
        weight: 2.5,
        opt: Some(w + 1),
        sh: new Shape.Box { w, h: 4 },
    }
}

fn parse_csv_cell(raw: str) -> Result<u64, BytesError> {
    let csv = Codec.csv_decode(Bytes.from_str(raw))?;
    Ok(csv.rows() * 10 + csv.cols(0))
}

fn roundtrip_url(raw: str) -> Result<str, BytesError> {
    let dec = Codec.url_decode(Codec.url_encode(Bytes.from_str(raw)))?;
    dec.into_utf8()
}

fn main() -> u64
    uses { Console, Fs }
{
    let b = Codec.varint_encode(300);
    let dv = Codec.varint_decode(b).unwrap_or(0);
    let zz = Codec.zigzag_decode(Codec.zigzag_encode(-42));
    let ud = roundtrip_url("hi world").unwrap_or("");
    let csv_n = parse_csv_cell("a,b\n1,2").unwrap_or(0);

    let m_i64 = pow_mod(2, 5, 1000).unwrap_or(0)
        + isqrt(81).unwrap_or(0)
        + gcd(48, 18).unwrap_or(0)
        + clamp(15, 0, 10).unwrap_or(0);
    let m_val = U64.from_bits(m_i64);

    let mut gg = Gguf.new();
    gg.set_meta_u64("layers", 4);
    let t = Tensor.fill(2, 2, 1.5);
    let t2 = t.matmul(t);
    let mut kv = KvStore.new();
    let inc = kv.incr("hits", 7);

    let k: u64 = 10;
    let mapped = Some(12).map(|x| x + k).and_then(|x| Some(x * 2)).unwrap_or(0);
    let ok_r: Result<u64, BytesError> = Ok(20);
    let r_val = ok_r.map(|x| x + 5).unwrap_or(0);

    let met = make_metrics(6);
    let agg = shape_score(met.sh) + met.opt.unwrap_or(0);

    Console.print(f"{dv} {zz} {ud} {csv_n} {m_val} {t2.sum()} {inc} {mapped} {r_val} {agg}");
    dv + csv_n + m_val + inc + mapped + r_val + agg
}
"#;
    std::fs::write(&full_ax, full_src).unwrap();

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let obj_p = tmp_dir.join("v36_arm64.o");
        let bin_p = tmp_dir.join("v36_arm64_bin");
        let c = Command::new(&stage1_bin)
            .args([
                "--obj-arm64",
                full_ax.to_str().unwrap(),
                obj_p.to_str().unwrap(),
            ])
            .output()
            .expect("v36 --obj-arm64");
        assert!(
            c.status.success(),
            "v36 --obj-arm64 failed:\n{}{}",
            String::from_utf8_lossy(&c.stdout),
            String::from_utf8_lossy(&c.stderr)
        );
        assert!(
            String::from_utf8_lossy(&c.stdout).contains("PROVEN functions: 18"),
            "expected all 18 std_math functions Z3 proven:\n{}",
            String::from_utf8_lossy(&c.stdout)
        );
        let rt_archive = axiom_rt::archive::cached_runtime_archive_path().expect("rt archive");
        let lk = Command::new("cc")
            .args([
                obj_p.to_str().unwrap(),
                rt_archive.to_str().unwrap(),
                "-framework",
                "Metal",
                "-framework",
                "Foundation",
                "-lobjc",
                "-Wl,-dead_strip",
                "-o",
                bin_p.to_str().unwrap(),
            ])
            .output()
            .expect("link v36 arm64");
        assert!(
            lk.status.success(),
            "link v36 failed:\n{}",
            String::from_utf8_lossy(&lk.stderr)
        );
        let ex = Command::new(&bin_p).output().expect("exec v36 arm64");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        // 300 + 22 + (32+9+6+10=57) + 7 + 44 + 25 + (24+7=31) = 486
        assert!(
            out.contains("300 -42 hi world 22 57 18 7 44 25 31")
                && out.contains("[Axiom Stage-1 Native] 486"),
            "unexpected v36 ARM64 output:\n{out}"
        );
    }

    {
        let x64_o = tmp_dir.join("v36_x64.o");
        let c = Command::new(&stage1_bin)
            .args([
                "--obj-x86_64",
                full_ax.to_str().unwrap(),
                x64_o.to_str().unwrap(),
            ])
            .output()
            .expect("v36 --obj-x86_64");
        assert!(
            c.status.success(),
            "v36 --obj-x86_64 failed:\n{}{}",
            String::from_utf8_lossy(&c.stdout),
            String::from_utf8_lossy(&c.stderr)
        );
        let bytes = std::fs::read(&x64_o).expect("read v36 x64 .o");
        assert_eq!(&bytes[0..4], b"\x7fELF");
    }

    // 3. Pure-Axiom Typed Holes (`holes`)
    let holes = Command::new(&stage1_bin)
        .args(["holes", "examples/ai_typed_holes.ax", "--json"])
        .output()
        .expect("axiomc holes");
    assert!(holes.status.success());
    let hj: serde_json::Value = serde_json::from_slice(&holes.stdout).expect("holes json");
    assert_eq!(hj["holes"].as_array().unwrap().len(), 1);
    assert_eq!(hj["holes"][0]["id"], "compute_fee");
    assert_eq!(hj["holes"][0]["expected_type"], "u64");

    // 4. Native compiled `sim` (shrinks `sum_upto_buggy` to minimal counterexample `11`) & `fuzz`
    let sim = Command::new(&stage1_bin)
        .args([
            "sim",
            "examples/verification/sim_counterexample.ax",
            "--json",
        ])
        .output()
        .expect("axiomc sim");
    assert_eq!(sim.status.code(), Some(2));
    let sj: serde_json::Value = serde_json::from_slice(&sim.stdout).expect("sim json");
    let sres = sj["results"].as_array().unwrap();
    assert!(sres.iter().any(|r| {
        r["fn_name"] == "sum_upto_buggy"
            && r["status"] == "SIM_FAILED"
            && r["counterexample"] == serde_json::json!(["11"])
    }));
    assert!(
        sres.iter()
            .any(|r| r["fn_name"] == "sum_upto_correct" && r["status"] == "SIM_PASSED")
    );

    let fuzz = Command::new(&stage1_bin)
        .args([
            "fuzz",
            "examples/verification/sim_counterexample.ax",
            "--fn",
            "sum_upto_correct",
            "--iters",
            "2000",
            "--json",
        ])
        .output()
        .expect("axiomc fuzz");
    assert!(fuzz.status.success());
    let fj: serde_json::Value = serde_json::from_slice(&fuzz.stdout).expect("fuzz json");
    assert_eq!(fj["all_passed"], true);
    assert_eq!(fj["found_bug"], false);

    // 5. Native compiled distributed chaos `cluster-sim` (buggy -> exit 2, idempotent -> exit 0)
    let cbug = Command::new(&stage1_bin)
        .args(["cluster-sim", "examples/distributed_buggy.ax", "--json"])
        .output()
        .expect("axiomc cluster-sim buggy");
    assert_eq!(cbug.status.code(), Some(2));
    let cbj: serde_json::Value = serde_json::from_slice(&cbug.stdout).expect("csim buggy json");
    assert_eq!(cbj["status"], "CLUSTER_BUG_FOUND");

    let cok = Command::new(&stage1_bin)
        .args([
            "cluster-sim",
            "examples/distributed_idempotent.ax",
            "--json",
        ])
        .output()
        .expect("axiomc cluster-sim idempotent");
    assert!(cok.status.success());
    let cokj: serde_json::Value = serde_json::from_slice(&cok.stdout).expect("csim ok json");
    assert_eq!(cokj["status"], "CLUSTER_VERIFIED");

    // 6. Pure-Axiom `infer-specs --write --json` + Z3 verification
    let inf_ax = tmp_dir.join("v36_infer.ax");
    std::fs::write(
        &inf_ax,
        "module v36_infer\nfn safe_div(a: u64, b: u64) -> u64 { a / b }\nfn sub_pos(a: u64, b: u64) -> u64 { a - b }\nfn main() -> u64 { safe_div(20, 4) + sub_pos(10, 3) }\n",
    )
    .unwrap();
    let inf = Command::new(&stage1_bin)
        .args(["infer-specs", inf_ax.to_str().unwrap(), "--write", "--json"])
        .output()
        .expect("axiomc infer-specs");
    assert!(inf.status.success());
    let ij: serde_json::Value = serde_json::from_slice(&inf.stdout).expect("infer-specs json");
    assert_eq!(ij["verified"], true);
    assert_eq!(ij["written"], true);
    assert_eq!(ij["proven_before"], 0);
    assert_eq!(ij["proven_after"], 2);
    let chk_inf = Command::new(&stage1_bin)
        .args(["--verify-only", inf_ax.to_str().unwrap()])
        .output()
        .expect("verify inferred specs");
    assert!(chk_inf.status.success());

    // 7. 17-tool pure-Axiom MCP server (`tools/list` + calling `axiom_holes` & `axiom_cluster_sim`)
    let mut mcp = Command::new(&stage1_bin)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn v36 mcp");
    {
        use std::io::Write;
        let stdin = mcp.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"axiom_holes","arguments":{{"path":"examples/ai_typed_holes.ax"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"axiom_cluster_sim","arguments":{{"path":"examples/distributed_buggy.ax"}}}}}}"#
        )
        .unwrap();
    }
    let mcp_out = mcp.wait_with_output().expect("v36 mcp output");
    assert!(mcp_out.status.success());
    let mcp_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&mcp_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid v36 mcp json"))
        .collect();
    assert_eq!(mcp_lines.len(), 4);
    assert_eq!(
        mcp_lines[1]["result"]["tools"].as_array().unwrap().len(),
        17
    );
    assert!(
        mcp_lines[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("compute_fee")
    );
    assert!(
        mcp_lines[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("CLUSTER_BUG_FOUND")
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
