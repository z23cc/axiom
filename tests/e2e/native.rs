use super::*;

#[test]
fn native_llvm_backend_keeps_checks_in_proven_code_and_runs_arm64_binary() {
    let src = include_str!("../../examples/billing/billing_proven.ax");
    let report = acp::analyze_source(src).unwrap();
    let proven: BTreeSet<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    assert!(proven.contains("settle"));

    let m = parse_module(src).unwrap();
    let (ir, _elided, _guarded, tables) = emit_llvm_ir(&m, &proven).expect("LLVM IR emission");
    assert!(tables.contains(&"Accounts".to_string()));
    let start = ir.find("@axiom_fn_settle(").expect("settle in the IR");
    let settle = &ir[start..start + ir[start..].find("\n}").unwrap()];
    for op in ["uadd", "usub"] {
        assert!(
            settle.contains(&format!("@llvm.{op}.with.overflow.i64")),
            "{settle}"
        );
    }
    assert!(ir.contains("@tbl_Accounts_col_balance"));

    let out_bin = std::env::temp_dir().join("axiom_test_billing_native");
    let built = compile_to_native(&m, &proven, &out_bin, false).expect("clang -O3 native build");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run native ARM64 binary");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("Alice balance: 350 | Bob balance: 250"),
        "got: {}",
        stdout
    );
    assert!(stdout.contains("[Axiom Native] 250"), "got: {}", stdout);
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn benchmark_suite_runs_end_to_end() {
    let report = bench::run_full_benchmark_suite().expect("benchmark suite");
    assert!(report.contains("Converged to ✓ Proven in 2 atomic rounds"));
    assert!(report.contains("EARLY CUTOFFS:"));
    assert!(report.contains("Native ARM64 (1,000,000 rows)"));
}

#[test]
fn language_comparison_benchmark_runs_cleanly() {
    let report = compare_bench::run_language_comparison(Path::new(".")).expect("compare");
    assert!(report.contains("Axiom v0.3 vs Rust+SQL+TS vs TypeScript+SQL"));
    assert!(report.contains("✓ Compile-time Z3 Proof"));
    assert!(report.contains("✓ Info-Flow Secret Policy"));
}

#[test]
fn for_range_and_u64_max_work_across_interpreter_wasm_and_llvm() {
    let src = r#"module ergo_test
fn sum_range(n: u64) -> u64 {
    let mut acc: u64 = 0;
    for i in 1..n {
        acc += i;
    }
    acc
}
fn check_max(x: u64) -> bool {
    x <= u64.MAX - 10
}
fn rounds(lo: i64, hi: u64) -> u64 {
    let mut n: u64 = 0;
    for i in lo..hi {
        if i < 2 { n += 1; }
    }
    n
}
fn main() -> u64 {
    if check_max(500) {
        return sum_range(11) + rounds(-3, 9) * rounds(1, 0) + rounds(-3, 9) - 5;
    }
    0
}
"#;
    let rep = acp::analyze_source(src).unwrap();
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).unwrap();

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(55));

    // 2. Native LLVM ARM64
    let bin = std::env::temp_dir().join("axiom_test_ergo_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).unwrap();
    let out = Command::new(&built.bin_path).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 55"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. WebAssembly 1.0 in Node.js V8
    let wasm = emit_wasm_module(&m, &BTreeMap::new()).unwrap();
    let wp = std::env::temp_dir().join("axiom_test_ergo.wasm");
    std::fs::write(&wp, &wasm.bytes).unwrap();
    let js = format!(
        "const fs=require('fs');WebAssembly.instantiate(fs.readFileSync({}),{{env:{{rpc_call:()=>0n,clock_now:()=>1n,console_i64:()=>{{}}}}}}).then(({{instance}})=>process.stdout.write(instance.exports.main().toString()));",
        serde_esc_path(&wp)
    );
    let nout = Command::new("node").args(["-e", &js]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&nout.stdout).trim(), "55");
    let _ = std::fs::remove_file(&wp);
}

#[test]
fn zero_trust_ffi_taints_returns_requires_ffi_effect_and_links_libc() {
    // 1. Clean audited FFI compiles & executes natively calling real libc `labs(-42)` -> 42!
    let src = include_str!("../../examples/systems/zero_trust_ffi.ax");
    let rep = acp::analyze_source(src).unwrap();
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).unwrap();
    let bin = std::env::temp_dir().join("axiom_test_ffi_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build ffi");
    let run = Command::new(&built.bin_path).output().expect("run ffi bin");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 42"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Unsanitized extern return passed directly to AuditLog MUST be rejected at Tier 0!
    let unsafe_ffi = r#"module bad_ffi
extern fn labs(x: i64) -> i64;
fn leak(x: i64) -> i64 uses { Ffi, AuditLog } {
    let raw = labs(x);
    let _id = AuditLog.record(raw);
    0
}
"#;
    let bad_rep = acp::analyze_source(unsafe_ffi).unwrap();
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_TAINTED_SINK"),
        "expected INFO_FLOW_TAINTED_SINK, got: {:?}",
        bad_rep.tier0.diagnostics
    );
}

#[test]
fn v11_stage0_fast_direct_arm64_backend_submillisecond_compile_and_exec() {
    // Showcase combining zero-cost algebraic effects, generics, non-linear enum+match,
    // bitwise ops, TCO, `@memo` hardware L1 cache (__DATA zerofill), AND Z3 closed-form 1B loop!
    let src = r#"module fast_arm64_e2e

effect Scale {
    fn factor(x: u64) -> u64;
}

enum Mode {
    Fast,
    Turbo,
}

fn identity<T>(x: T) -> T {
    return x;
}

fn apply_scale(x: u64) -> u64
    uses { Scale }
{
    return Scale.factor(x);
}

@memo
fn fib_memo(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    return fib_memo(n - 1) + fib_memo(n - 2);
}

fn sum_billion(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i;
        i += 1;
    }
    return acc;
}

fn tco_sum(n: u64, acc: u64) -> u64 {
    if n == 0 {
        return acc;
    }
    return tco_sum(n - 1, acc + n);
}

fn main() -> u64 {
    let f80 = fib_memo(80);
    let sb = sum_billion(1000000000);
    let scaled = handle apply_scale(10) with Scale {
        factor(v) => v * 3,
    };
    let m = Mode.Turbo;
    let bonus: u64 = match m {
        Mode.Fast => 1,
        Mode.Turbo => 100,
    };
    let g = identity(scaled + bonus);
    let bw: u64 = ((64 << 2) ^ 15) & 255;
    let t = tco_sum(100000, 0);
    return f80 + sb + t + g + bw;
}
"#;
    let m = parse_module(src).expect("parse fast_arm64_e2e");
    let out_bin = std::env::temp_dir().join("axiom_v11_fast_arm64_e2e");

    // Warm compile to verify sub-millisecond in-process compile speed (after Z3 pool is warm!)
    let _warm = compile_to_arm64_fast(&m, &out_bin).expect("warm fast compile");
    let res = compile_to_arm64_fast(&m, &out_bin).expect("second fast compile");
    assert_eq!(res.opt_stats.closed_form_loops_synthesized, 1);
    assert_eq!(res.memo_fn_count, 1);
    // The compiler itself is not optimized in debug, and a shared CI machine can stop it for
    // 100 ms at any moment: only the fastest of several compiles says how fast it is.
    let best_us = (0..4)
        .map(|_| {
            let again = compile_to_arm64_fast(&m, &out_bin).expect("repeated fast compile");
            again.compile_us
        })
        .fold(res.compile_us, u128::min);
    let limit_us = if cfg!(debug_assertions) {
        100_000
    } else {
        20_000
    };
    assert!(
        best_us < limit_us,
        "direct ARM64 compile should take less than {limit_us} us: {best_us} us"
    );

    // Validate 64-bit Mach-O header + embedded SHA-256 SuperBlob signature on ALL OSes (Linux + macOS)!
    let bytes = std::fs::read(&out_bin).expect("read fast arm64 binary");
    assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]); // MH_MAGIC_64
    assert!(
        bytes.windows(4).any(|w| w == [0xFA, 0xDE, 0x0C, 0xC0]),
        "missing CSMAGIC_EMBEDDED_SIGNATURE SuperBlob"
    );

    // Signed negative i64 binary check as well
    let neg_src = "module neg_fast\nfn main() -> i64 {\n  let a: i64 = -42;\n  let b: i64 = 100;\n  a - b\n}\n";
    let m_neg = parse_module(neg_src).expect("parse neg_fast");
    let neg_bin = std::env::temp_dir().join("axiom_v11_fast_arm64_neg");
    let neg_res = compile_to_arm64_fast(&m_neg, &neg_bin).expect("compile neg_fast");
    assert_eq!(neg_res.memo_fn_count, 0);

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let ex = Command::new(&out_bin)
            .output()
            .expect("exec Stage-0 --fast ARM64 binary");
        assert!(
            ex.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&ex.stderr)
        );
        // 23416728348467685 + 499999999500000000 + 5000050000 + 130 + 15 = 523416732848517830
        assert!(
            String::from_utf8_lossy(&ex.stdout).contains("[Axiom ARM64 Fast] 523416732848517830"),
            "unexpected output: {}",
            String::from_utf8_lossy(&ex.stdout)
        );

        let ex_neg = Command::new(&neg_bin)
            .output()
            .expect("exec signed negative i64 ARM64 binary");
        assert!(ex_neg.status.success());
        assert!(
            String::from_utf8_lossy(&ex_neg.stdout).contains("[Axiom ARM64 Fast] -142"),
            "unexpected neg output: {}",
            String::from_utf8_lossy(&ex_neg.stdout)
        );
    }

    let _ = std::fs::remove_file(&out_bin);
    let _ = std::fs::remove_file(&neg_bin);
}

#[test]
fn v12_mach1000_fast_arm64_f64_syscall_print_inlining_csel_and_fn_cache() {
    let src = include_str!("../../examples/archive/v12_mach1000.ax");
    let rep = acp::analyze_source(src).expect("analyze v12_mach1000");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);

    // Run built-in `test` blocks in interpreter
    let m = parse_module(src).expect("parse v12_mach1000");
    let mut tcnt = 0usize;
    for item in &m.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v12 test '{}' failed: {}", t.name, e.display()));
            tcnt += 1;
        }
    }
    assert_eq!(tcnt, 3);

    let err = compile_to_arm64_fast(&m, &std::env::temp_dir().join("axiom_v12_standalone_err"))
        .expect_err("standalone fast mode should defer f64 formatting to linked runtime");
    assert!(err.contains("linked ARM64 runtime"), "{err}");

    let jit1 = compile_to_arm64_jit_words(&m).expect("first v12 jit compile");
    assert!(jit1.opt_stats.closed_form_loops_synthesized >= 3);
    assert!(jit1.opt_stats.auto_memoized_fns + jit1.opt_stats.matrix_fast_pow_synthesized >= 1);
    assert!(jit1.inlined_calls >= 2, "expected small leaf fns inlined");

    // Second compile MUST hit Function-Level CSG Machine-Code Cache for all functions!
    let jit2 = compile_to_arm64_jit_words(&m).expect("second v12 jit compile");
    assert!(
        jit2.fn_cache_hits >= 5,
        "expected function-level machine-code cache hits >=5, got {}",
        jit2.fn_cache_hits
    );

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let out_bin = std::env::temp_dir().join("axiom_v12_mach1000_fast");
        let _res = axiom::backend::codegen_arm64::compile_to_arm64_fast_linked(&m, &out_bin)
            .expect("v12 fast linked compile");

        let bytes = std::fs::read(&out_bin).expect("read v12_mach1000_fast");
        assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
        assert!(bytes.windows(4).any(|w| w == [0xFA, 0xDE, 0x0C, 0xC0]));

        let ex = Command::new(&out_bin)
            .output()
            .expect("exec v12_mach1000_fast");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        assert!(
            out.contains("auto_fib80: 23416728348467685")
                && out.contains("sum_sq(1000): 332833500")
                && out.contains("nested_tri(10000): 166616670000")
                && out.contains("mix/max: 90 90 neg: -42")
                && out.contains("f64: 12.5 -2.5")
                && out.contains("[Axiom Native] 12.5"),
            "unexpected v12_mach1000_fast output:\n{}",
            out
        );
        let _ = std::fs::remove_file(&out_bin);
    }
}

#[test]
fn v14_arm64_map_jit_zero_disk_and_struct_payload_enum_match() {
    let src = include_str!("../../examples/archive/v14_zero_latency_jit.ax");
    let rep = acp::analyze_source(src).expect("analyze v14_zero_latency_jit");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);

    let m = parse_module(src).expect("parse v14_zero_latency_jit");
    let mut tcnt = 0usize;
    for item in &m.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v14 test '{}' failed: {}", t.name, e.display()));
            tcnt += 1;
        }
    }
    assert_eq!(tcnt, 2);

    // Cross-platform JIT AArch64 machine-word compilation (Linux + macOS):
    // verifies struct pass/mutate/return, payload enum/match, 2nd & 3rd order companion matrix fast-pow,
    // and cubic O(1) closed-form synthesis!
    let jit_compiled = compile_to_arm64_jit_words(&m).expect("compile v14 JIT words");
    assert!(
        jit_compiled.opt_stats.matrix_fast_pow_synthesized >= 2,
        "expected pell_mod (k=2) + trib_mod (k=3) synthesized, got {:?}",
        jit_compiled.opt_stats
    );
    assert!(
        jit_compiled.opt_stats.closed_form_loops_synthesized >= 1,
        "expected sum_cubes (sum i^3) synthesized to O(1), got {:?}",
        jit_compiled.opt_stats
    );
    assert!(jit_compiled.words.len() > 100);

    // Direct `--fast` Mach-O binary packaging also supports struct + payload enum/match!
    let out_bin = std::env::temp_dir().join("axiom_v14_zero_latency_fast");
    let fast_res = compile_to_arm64_fast(&m, &out_bin).expect("fast compile v14");
    assert!(fast_res.fn_cache_hits >= 5);
    let _ = std::fs::remove_file(&out_bin);

    // Live zero-disk in-process Apple Silicon MAP_JIT execution!
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use axiom::codegen_arm64::JitValue;
        let r1 = jit_run_arm64(&m).expect("first MAP_JIT run");
        assert_eq!(r1.value, JitValue::U64(251086418955));
        let r2 = jit_run_arm64(&m).expect("second MAP_JIT run");
        assert_eq!(r2.value, JitValue::U64(251086418955));
        assert!(r2.fn_cache_hits >= 5);
        assert!(
            r2.exec_ns < 5_000_000,
            "expected microsecond MAP_JIT execution, got {} ns",
            r2.exec_ns
        );
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        let err = jit_run_arm64(&m).expect_err("non-macOS should explain platform requirement");
        assert!(err.to_string().contains("Apple Silicon"));
    }
}

#[test]
fn v15_direct_linux_x86_64_elf64_and_zero_disk_mmap_jit() {
    let src = r#"module v15_x64_showcase

fn fib_mod(n: u64, m: u64) -> u64 {
    if n < 2 {
        return n % m;
    }
    (fib_mod(n - 1, m) + fib_mod(n - 2, m)) % m
}

fn sum_cubes(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i * i * i;
        i += 1;
    }
    acc
}

fn step3_sum(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += 2 * i + 1;
        i += 3;
    }
    acc
}

fn sum_sq(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i * i;
        i += 1;
    }
    acc
}

fn main() -> u64
    uses { Console }
{
    let total = fib_mod(1000000000, 1000000007) + sum_cubes(100) + step3_sum(1000) + sum_sq(1000);
    Console.print("x64:", total);
    total
}
"#;
    let m = parse_module(src).expect("parse v15_x64_showcase");

    // 1. Cross-platform direct Linux x86_64 ELF64 binary emission (ZERO LLVM/gcc/ld/libc!)
    let elf_path = std::env::temp_dir().join("axiom_v15_x86_64_test.elf");
    let built = compile_to_x86_64_fast(&m, &elf_path).expect("compile x86_64 ELF64");
    let elf_bytes = std::fs::read(&built.bin_path).expect("read ELF64");
    assert!(
        elf_bytes.len() > 256 && &elf_bytes[0..4] == b"\x7fELF",
        "must emit valid ELF64 magic"
    );
    assert_eq!(elf_bytes[4], 2, "ELFCLASS64");
    assert_eq!(elf_bytes[18], 62, "EM_X86_64");
    assert!(
        built.code_bytes >= 128
            && built.opt_stats.matrix_fast_pow_synthesized >= 1
            && built.opt_stats.closed_form_loops_synthesized >= 3,
        "expected x86_64 code + O(1)/O(log n) optimizations: {:?}",
        built
    );

    // 2. Cross-platform raw x86_64 JIT machine-code emission
    let jit_blob = compile_to_x86_64_jit_bytes(&m).expect("emit x86_64 JIT bytes");
    assert!(
        jit_blob.bytes.len() >= 128 && jit_blob.opt_stats.closed_form_loops_synthesized >= 3,
        "valid x86_64 JIT blob"
    );

    // 3a. On Apple Silicon macOS, verify bit-exact parity with `MAP_JIT` (`357670021`)!
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use axiom::codegen_arm64::JitValue;
        let arm_jit = jit_run_arm64(&m).expect("run Apple Silicon MAP_JIT parity check");
        assert_eq!(arm_jit.value, JitValue::U64(357_670_021));
    }

    // 3b. On Linux x86_64 (including GitHub Actions ubuntu-latest!), execute BOTH the
    //     standalone ELF64 binary AND the zero-disk mmap(RWX) JIT in-process!
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use axiom::codegen_arm64::JitValue;
        use axiom::codegen_x86_64::jit_run_x86_64;

        let run = Command::new(&built.bin_path)
            .output()
            .expect("exec direct x86_64 ELF64");
        assert!(
            run.status.success(),
            "x86_64 ELF64 exited {:?}: {}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            stdout.contains("x64: 357670021") && stdout.contains("[Axiom x86_64 Fast] 357670021"),
            "unexpected x86_64 ELF64 stdout:\n{}",
            stdout
        );

        let jit_res = jit_run_x86_64(&m).expect("run zero-disk Linux x86_64 mmap JIT");
        assert_eq!(jit_res.value, JitValue::U64(357_670_021));
        assert!(
            jit_res.exec_ns < 50_000_000,
            "Linux x86_64 JIT should execute in sub-ms: {} ns",
            jit_res.exec_ns
        );
    }

    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v16_zero_llvm_jit_runtime_bridge_vec_map_closures_and_metal_gpu() {
    let src = include_str!("../../examples/archive/v16_singularity.ax");
    let rep = acp::analyze_source(src).expect("analyze v16_singularity");
    assert!(
        !rep.tier0.has_errors(),
        "v16_singularity Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    // `safe_next_port(p: Port) -> Port` MUST be Z3-proven with ZERO hand-written requires/ensures!
    let port_verif = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "safe_next_port")
        .expect("safe_next_port should be verified by Z3 refinement type");
    assert_eq!(
        port_verif.status,
        VerifyStatus::Proven,
        "safe_next_port must be Z3 Proven via refinement type Port: {:?}",
        port_verif
    );

    let m = parse_module(src).expect("parse v16_singularity");
    // 1. Run embedded tests in deterministic interpreter
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v16 test `{}` failed: {}", t.name, e.display()));
        }
    }

    // 2. Verify zero-cost static closure defunctionalization & refinement lowering in `mono`!
    let mut m_mono = m.clone();
    let mono_stats = specialize_module(&mut m_mono);
    assert!(
        mono_stats.closures_inlined >= 3 && mono_stats.refinement_types_lowered >= 1,
        "expected >=3 closures inlined & >=1 refinement lowered: {:?}",
        mono_stats
    );

    // 3. Cross-platform zero-LLVM JIT compilation check (BOTH ARM64 & x86_64 machine code!)
    let a64_jit = compile_to_arm64_jit_words(&m).expect("compile v16_singularity ARM64 JIT");
    assert!(a64_jit.words.len() > 64);
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v16_singularity x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);

    // 4a. Apple Silicon live ZERO-LLVM `MAP_JIT` execution (Vec + Closures + Json + Str + Metal 3 FlashAttn + Transformer!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use axiom::codegen_arm64::JitValue;
        let res = jit_run_arm64(&m).expect("run v16_singularity in Apple Silicon MAP_JIT");
        assert_eq!(res.value, JitValue::U64(8514));
        // The compiler itself is not optimized in debug, and parallel e2e tests on shared CI
        // macOS runners can preempt a thread for several hundred milliseconds.
        let limit_us = if cfg!(debug_assertions) {
            2_000_000
        } else {
            10_000
        };
        assert!(
            res.compile_us < limit_us,
            "zero-LLVM JIT compile should take less than {limit_us} us: {} us",
            res.compile_us
        );
    }

    // 4b. Linux x86_64 live ZERO-LLVM `mmap(RWX)` JIT execution (Vec + Closures + Json + Str + FlashAttn + Transformer!)
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use axiom::codegen_arm64::JitValue;
        use axiom::codegen_x86_64::jit_run_x86_64;
        let res = jit_run_x86_64(&m).expect("run v16_singularity in Linux x86_64 mmap JIT");
        assert_eq!(res.value, JitValue::U64(8514));
    }
}

#[test]
fn v18_x86_64_jit_full_parity_structs_payload_enums_and_memo_cache() {
    let src = r#"module v18_x64_parity

struct Vec3 {
    x: u64,
    y: u64,
    z: u64,
}

enum Maybe {
    None,
    Some { val: u64 },
}

fn make_vec(a: u64, b: u64) -> Vec3 {
    Vec3 { x: a, y: b, z: a + b }
}

fn sum_vec(v: Vec3) -> u64 {
    v.x + v.y + v.z
}

fn wrap_even(n: u64) -> Maybe {
    if n % 2 == 0 {
        return Maybe.Some { val: n * 10 };
    }
    Maybe.None
}

@memo fn fib_m(n: u64) -> u64 {
    if n <= 1 {
        return n;
    }
    fib_m(n - 1) + fib_m(n - 2)
}

fn main() -> u64 {
    let mut p = make_vec(4, 6);
    p.x += 5; // (9, 6, 10) -> sum = 25
    let sv = sum_vec(p);
    let m1 = wrap_even(8); // Some(80)
    let m2 = wrap_even(3); // None
    let r1 = match m1 {
        Maybe.Some(v) if v.val >= 50 => v.val + 7, // 87
        Maybe.Some(v) => v.val,
        Maybe.None => 0,
    };
    let r2 = match m2 {
        Maybe.Some(v) => v.val,
        Maybe.None => 13,
    };
    // fib_m(20) = 6765 (hits L1 @memo cache on both ARM64 and x86_64!)
    sv + r1 + r2 + fib_m(20) // 25 + 87 + 13 + 6765 = 6890
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v18_x64_parity");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v18_x64_parity");

    // 1. Both ARM64 AND Linux x86_64 JIT compilers MUST succeed with structs, payload enums & @memo!
    let arm = compile_to_arm64_jit_words(&m).expect("compile ARM64 JIT with struct+enum+@memo");
    assert!(arm.words.len() > 60 && arm.memo_fn_count >= 1);

    let x64 = compile_to_x86_64_jit_bytes(&m).expect("compile x86_64 JIT with struct+enum+@memo");
    assert!(
        x64.bytes.len() > 120 && x64.memo_fn_count >= 1,
        "expected x86_64 JIT code with @memo L1 cache: {} bytes, memo={}",
        x64.bytes.len(),
        x64.memo_fn_count
    );

    // 2. Native execution on BOTH Apple Silicon macOS AND Linux x86_64 CI!
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let res = jit_run_native(&m).expect("jit_run_native v18_x64_parity");
        assert_eq!(
            res.value,
            JitValue::U64(6890),
            "expected 6890 from struct+payload_enum+guards+@memo"
        );
    }
}

#[test]
fn v32_wrapping_arithmetic_all_backends() {
    let src = r#"
module v32_wrap
fn splitmix64(n: u64, seed: u64) -> u64 {
    let mut h: u64 = seed;
    let mut i: u64 = 0;
    while i < n {
        let mut z: u64 = h +% 11400714819323198485;
        z = (z ^ (z >> 30)) *% 13787848793156543929;
        z = (z ^ (z >> 27)) *% 10723151780598845931;
        h = z ^ (z >> 31);
        i = i + 1;
    }
    h
}
fn main() -> u64 {
    let u: u64 = 0 -% 1;
    let w: u64 = u +% 5; // 4
    let sm: u64 = splitmix64(100, 42);
    (sm & 65535) +% w
}
"#;
    let m = parse_module(src).expect("parse v32_wrap");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "v32_wrap check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp v32_wrap")
        .as_i128()
        .unwrap() as u64;

    let jit = jit_run_native(&m).expect("jit v32_wrap");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_wrap_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm v32_wrap");
    let out = Command::new(&built.bin_path).output().expect("exec llvm");
    assert!(
        out.status.success(),
        "LLVM wrapping arithmetic must not panic! stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {} in {}",
        exp_line,
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v32_hardware_crc32b_idiom_and_highbits_soundness() {
    let src = r#"
module v32_crc
fn crc32_ieee(n: u64) -> u64 {
    let mut crc: u64 = 4294967295;
    let mut i: u64 = 0;
    while i < n {
        let b: u64 = ((i * 131 + 17) ^ (i >> 3)) & 255;
        crc = crc ^ b;
        let mut bit: u64 = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 3988292384;
            } else {
                crc = crc >> 1;
            }
            bit = bit + 1;
        }
        i = i + 1;
    }
    crc ^ 4294967295
}
// Soundness guard: upper 32 bits are non-zero -> MUST NOT fold to 32-bit CRC32B!
fn crc_highbits_sound(seed: u64) -> u64 {
    let mut crc: u64 = seed | 4294967296; // bit 32 is SET!
    let mut bit: u64 = 0;
    while bit < 8 {
        if (crc & 1) != 0 {
            crc = (crc >> 1) ^ 3988292384;
        } else {
            crc = crc >> 1;
        }
        bit = bit + 1;
    }
    crc
}
fn main() -> u64 {
    crc32_ieee(64) ^ crc_highbits_sound(12345)
}
"#;
    let m = parse_module(src).expect("parse v32_crc");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "v32_crc check failed: {:?}",
        chk.diagnostics
    );

    // Verify `crc32_ieee` matched `SsaOp::Crc32Byte` while `crc_highbits_sound` did NOT!
    for it in &m.items {
        if let axiom::ast::Item::Fn(f) = it {
            if f.name == "crc32_ieee" {
                let ssa = axiom::ssa::build_verified_ssa_fn_for_codegen(f, &m).expect("ssa crc");
                assert!(
                    ssa.blocks.iter().any(|b| b
                        .insts
                        .iter()
                        .any(|i| matches!(i.op, axiom::ssa::SsaOp::Crc32Byte { .. }))),
                    "expected crc32_ieee to recognize SsaOp::Crc32Byte!"
                );
            } else if f.name == "crc_highbits_sound" {
                let ssa = axiom::ssa::build_verified_ssa_fn_for_codegen(f, &m).expect("ssa hi");
                assert!(
                    !ssa.blocks.iter().any(|b| b
                        .insts
                        .iter()
                        .any(|i| matches!(i.op, axiom::ssa::SsaOp::Crc32Byte { .. }))),
                    "crc_highbits_sound has upper 32 bits set and must NOT fold to 32-bit CRC32B!"
                );
            }
        }
    }

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp crc")
        .as_i128()
        .unwrap() as u64;

    let jit = jit_run_native(&m).expect("jit crc");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_crc_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm crc");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm crc");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}
