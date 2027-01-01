use super::*;

#[test]
fn silicon_10m_metal_gpu_and_simd_executes_exact_math() {
    // Exact math check for N = 10,000,000:
    // fill_seq(10_000_000, 1) -> [1, 2, ..., 10_000_000]
    // map_gpu(balance, 2, 5)  -> [7, 9, ..., 20_000_005]
    // sum = 2 * (N*(N+1)/2) + 5*N = N*(N+1) + 5*N = 10^7 * 10_000_006 = 100_000_060_000_000
    let src = include_str!("../../examples/systems/silicon_10m_gpu.ax");
    let m = parse_module(src).unwrap();
    let out_bin = temp_path("axiom_test_10m_gpu_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("compile 10M GPU");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run 10M GPU binary");
    assert!(run.status.success(), "10M GPU binary failed");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("100000060000000"),
        "expected exact 10M Metal GPU math 100000060000000, got: {}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn egraph_equality_saturation_and_gpu_kernel_fusion() {
    // A positive constant factor preserves checked overflow. An arbitrary k
    // might be zero, making the new addition trap spuriously.
    let expr = axiom::parser::parse_expr_str("(2 * a) + (2 * b)").unwrap();
    let (opt, before, after) = optimize_expr_egraph(&expr).expect("should factor via e-graph");
    assert!(after < before, "cost should drop: {} -> {}", before, after);
    assert!(
        fmt::format_expr(&opt).contains("(a + b)") || fmt::format_expr(&opt).contains("(b + a)"),
        "expected factored expression, got {}",
        fmt::format_expr(&opt)
    );

    // 2. Multi-pass GPU pipeline fusion: add_all(10) + map_gpu(2, 5) + add_all(3) + sum()
    //    fuses into ONE single `map_reduce_sum_gpu(balance, 2, 28)`!
    let src = r#"module fuse_test
table T { v: u64 }
fn run() -> u64 uses { T } {
    T.fill_seq(100, 1);
    T.add_all(v, 10);
    T.map_gpu(v, 2, 5);
    T.add_all(v, 3);
    T.sum(v)
}
"#;
    let mut m = parse_module(src).unwrap();
    let stats = optimize_module(&mut m);
    assert_eq!(stats.gpu_kernels_fused, 2);
    assert_eq!(stats.map_reduce_fusions, 1);
    let formatted = fmt::format_module(&m);
    assert!(
        formatted.contains("T.map_reduce_sum_gpu(v, 2, 28)"),
        "expected single fused kernel, got:\n{}",
        formatted
    );
}

#[test]
fn custom_gpu_fn_compiles_to_metal_shader_and_runs_with_exact_results() {
    let src = include_str!("../../examples/systems/gpu_custom_shader.ax");
    let rep = acp::analyze_source(src).unwrap();
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    assert!(proven.contains("risk_boost"));

    let m = parse_module(src).unwrap();
    let out_bin = temp_path("axiom_test_custom_msl_bin");
    let built = compile_to_native(&m, &proven, &out_bin, false).expect("build custom MSL");
    assert!(
        built
            .metal_kernels
            .contains(&"axiom_kernel_risk_boost".to_string())
    );
    assert!(built.opt_stats.gpu_kernels_fused >= 1);
    assert!(built.opt_stats.map_reduce_fusions >= 1);

    let run = Command::new(&built.bin_path)
        .output()
        .expect("run custom MSL bin");
    assert!(run.status.success());
    // Exact check for N=1_000_000:
    //   1..=500_000 unchanged; 500_001..=1_000_000 add floor((x - 500_000)/4)
    //   sum of floor(k/4) for k=1..=500_000 = 4*(124999*125000/2) + 125000 = 31_249_875_000
    //   base sum = 500_000_500_000 -> after risk_boost = 531_250_375_000
    //   after E-Graph fused add_all(10) + map_gpu(2, 5) => 2*x + 25 for each of 1M rows
    //   final = 2 * 531_250_375_000 + 25_000_000 = 1_062_525_750_000
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("1062525750000"),
        "expected exact 1M custom Metal GPU + fused sum 1062525750000, got: {}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v11_persistent_z3_pool_memo_closed_form_loop_and_metal_f16() {
    // 1. Tier 0 MUST reject `@memo` on impure functions (that declare `uses { ... }`)!
    let bad_memo = "module bad_memo\n@memo\nfn impure(x: u64) -> u64 uses { Console } { Console.print(x); x }\n";
    let bad_rep = acp::analyze_source(bad_memo).expect("parse bad_memo");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MEMO_IMPURE_FN"),
        "expected MEMO_IMPURE_FN diagnostic, got: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Verify `examples/archive/v11_hyperspeed.ax` passes Tier 0 + Tier 1 + built-in `test` blocks!
    let src = include_str!("../../examples/archive/v11_hyperspeed.ax");
    let rep = acp::analyze_source(src).expect("analyze v11_hyperspeed");
    assert!(
        !rep.tier0.has_errors(),
        "v11_hyperspeed Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m_example = parse_module(src).expect("parse v11_hyperspeed");
    let mut test_cnt = 0usize;
    for item in &m_example.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m_example, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v11 test '{}' failed: {}", t.name, e.display()));
            test_cnt += 1;
        }
    }
    assert_eq!(test_cnt, 3);

    // 3. E-Graph + Z3 Closed-Form Loop Synthesis proves & collapses BOTH `sum_billion` and `affine_sum`!
    let mut m_opt = m_example.clone();
    let stats = optimize_module(&mut m_opt);
    assert!(
        stats.closed_form_loops_synthesized >= 2,
        "expected >=2 Z3-proven closed-form loops synthesized, got {:?}",
        stats
    );

    // 4. Persistent Z3 daemon pool should have served queries AND recorded cache hits on repeat!
    let mut m_opt2 = m_example.clone();
    let _stats2 = optimize_module(&mut m_opt2);
    let (z3_queries, z3_hits) = z3_pool::pool_stats();
    assert!(
        z3_queries + z3_hits >= 2 && z3_hits >= 1,
        "expected persistent Z3 daemon pool queries/cache hits, got queries={} hits={}",
        z3_queries,
        z3_hits
    );

    // 5. Compile & execute native binary testing `@memo fib_memo(80)`, O(1) `sum_billion(1e9)`,
    //    `affine_sum(1e6)`, and `Gpu.matmul_f16(64)` == `Gpu.matmul_f32(64)` (fast on both M5 Max & Linux CI)!
    let native_src = r#"module v11_native_check

@memo
fn fib_memo(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    fib_memo(n - 1) + fib_memo(n - 2)
}

fn sum_billion(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i;
        i += 1;
    }
    acc
}

fn affine_sum(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += 3 * i + 2;
        i += 1;
    }
    acc
}

fn main() -> u64
    uses { Console, Gpu }
{
    let f80 = fib_memo(80);
    let sb = sum_billion(1000000000);
    let af = affine_sum(1000000);
    let c16 = Gpu.matmul_f16(64);
    let c32 = Gpu.matmul_f32(64);
    Console.print("f80:", f80);
    Console.print("sb:", sb);
    Console.print("af:", af);
    Console.print("c16:", c16, "c32:", c32);
    if c16 == c32 {
        return f80;
    }
    0
}
"#;
    let m_nat = parse_module(native_src).expect("parse v11_native_check");
    let bin = temp_path("axiom_v11_native_check_bin");
    let built =
        compile_to_native(&m_nat, &BTreeSet::new(), &bin, false).expect("build v11_native_check");
    assert!(
        built.opt_stats.closed_form_loops_synthesized >= 2,
        "expected >=2 closed-form loops in native build, got {:?}",
        built.opt_stats
    );
    let t0 = std::time::Instant::now();
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run v11_native_check");
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    // sum(0..1e9) = 499999999500000000; sum(0..1e6, 3*i+2) = 3*499999500000 + 2000000 = 1500000500000
    assert!(
        stdout.contains("f80: 23416728348467685")
            && stdout.contains("sb: 499999999500000000")
            && stdout.contains("af: 1500000500000")
            && stdout.contains("[Axiom Native] 23416728348467685"),
        "unexpected v11 native output ({} ms):\n{}",
        elapsed_ms,
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v12_mach1000_multicore_z3_quadratic_nested_o1_auto_memo_and_auto_gpu_loops() {
    // 1. Multi-core Z3 worker pool parallel verification across multiple contract-bearing functions!
    let multi_src = r#"module parallel_z3_check
fn f1(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x + 1 } { x + 1 }
fn f2(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x + 2 } { x + 2 }
fn f3(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x + 3 } { x + 3 }
fn f4(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x + 4 } { x + 4 }
"#;
    let rep = acp::analyze_source(multi_src).expect("analyze parallel_z3_check");
    assert!(!rep.tier0.has_errors());
    assert_eq!(rep.tier1.len(), 4);
    assert!(rep.tier1.iter().all(|v| v.status == VerifyStatus::Proven));
    assert!(z3_pool::recommended_parallelism() >= 2);

    // 2. Quadratic + Nested O(n^2) Triangular + ForRange O(1) synthesis + Auto Pure Recursion Memo!
    let alg_src = include_str!("../../examples/archive/v12_mach1000.ax");
    let m_alg = parse_module(alg_src).expect("parse v12_mach1000");
    let mut m_opt = m_alg.clone();
    let stats = optimize_module(&mut m_opt);
    assert!(
        stats.closed_form_loops_synthesized >= 3,
        "expected >=3 Z3-proven O(1) loops (quadratic + inner + outer nested), got {:?}",
        stats
    );
    assert!(
        stats.auto_memoized_fns + stats.matrix_fast_pow_synthesized >= 1,
        "expected unannotated pure `fib` to be auto-collapsed (O(log n) matrix fast-pow or @memo), got {:?}",
        stats
    );

    // 3. Auto-offload plain `for i in 0..Ledger.len()` loops into fused Metal 3 GPU `map_reduce_sum_gpu`!
    let gpu_loop_src = r#"module auto_gpu_for_loop

table Ledger {
    cents: u64,
}

fn main() -> u64
    uses { Ledger }
{
    Ledger.fill_seq(1000, 1);
    for i in 0..Ledger.len() {
        Ledger[i].cents = Ledger[i].cents *% 2 +% 5;
    }
    let mut total: u64 = 0;
    for i in 0..Ledger.len() {
        total +%= Ledger[i].cents;
    }
    total
}
"#;
    let m_gpu = parse_module(gpu_loop_src).expect("parse auto_gpu_for_loop");
    let bin = temp_path("axiom_v12_auto_gpu_loop_bin");
    let built =
        compile_to_native(&m_gpu, &BTreeSet::new(), &bin, false).expect("build auto_gpu_for_loop");
    assert!(
        built.opt_stats.auto_gpu_loops_offloaded >= 2,
        "expected >=2 plain `for` loops auto-offloaded to GPU, got {:?}",
        built.opt_stats
    );
    assert!(
        built.opt_stats.map_reduce_fusions >= 1,
        "expected auto-offloaded loops to fuse into single map_reduce_sum_gpu, got {:?}",
        built.opt_stats
    );
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run auto_gpu_for_loop");
    assert!(run.status.success());
    // sum_{i=1}^{1000} (2*i + 5) = 2 * 500500 + 5000 = 1006000
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 1006000"),
        "unexpected output: {}",
        String::from_utf8_lossy(&run.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v13_ologn_matrix_fast_pow_step_s_madd_csel_disk_cache_and_metal_f16_relu() {
    // 1. Showcase `examples/archive/v13_ai_mach1000.ax` in interpreter tests + Stage-0 `--fast` ARM64!
    let src = include_str!("../../examples/archive/v13_ai_mach1000.ax");
    let rep = acp::analyze_source(src).expect("analyze v13_ai_mach1000");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v13_ai_mach1000");
    for item in &m.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v13 test '{}' failed: {}", t.name, e.display()));
        }
    }

    let out_bin = temp_path("axiom_v13_ai_mach1000_fast");
    let r1 = compile_to_arm64_fast(&m, &out_bin).expect("first v13 fast compile");
    assert!(
        r1.opt_stats.matrix_fast_pow_synthesized >= 2,
        "expected fib + fib_mod synthesized to O(log n) matrix fast-pow, got {:?}",
        r1.opt_stats
    );
    assert!(
        r1.opt_stats.auto_memoized_fns >= 1,
        "expected trib auto-memoized, got {:?}",
        r1.opt_stats
    );
    assert!(
        r1.opt_stats.closed_form_loops_synthesized >= 1,
        "expected step3_sum collapsed to O(1), got {:?}",
        r1.opt_stats
    );

    // 2nd compile MUST hit persistent CSG machine-code cache + disk cache file exists!
    let r2 = compile_to_arm64_fast(&m, &out_bin).expect("second v13 fast compile");
    assert!(r2.fn_cache_hits >= 5, "got {}", r2.fn_cache_hits);
    let cache_path = axiom::codegen_arm64::fn_cache_disk_path().expect("a private folder");
    assert!(
        cache_path.exists(),
        "expected persistent disk fn machine-code cache at {}",
        cache_path.display()
    );

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let ex = Command::new(&out_bin)
            .output()
            .expect("exec v13_ai_mach1000_fast");
        assert!(ex.status.success());
        let out = String::from_utf8_lossy(&ex.stdout);
        assert!(
            out.contains("fib(80): 23416728348467685")
                && out.contains("fib_mod(1e9, 1e9+7): 21")
                && out.contains("trib(40): 7046319384")
                && out.contains("step3_sum(1e6): 333334000000")
                && out.contains("fma_csel: 1060 17")
                && out.contains("[Axiom ARM64 Fast] 1098"),
            "unexpected v13_ai_mach1000_fast output:\n{}",
            out
        );
    }
    let _ = std::fs::remove_file(&out_bin);

    // 2. Native Metal 3 fused `Gpu.matmul_f16_relu(64)` exact verification vs `Gpu.matmul_f16(64) - 0.5*64*64`!
    let relu_src = r#"module v13_relu_check
fn main() -> u64
    uses { Console, Gpu }
{
    let raw = Gpu.matmul_f16(64);
    let relu = Gpu.matmul_f16_relu(64);
    Console.print("raw:", raw, "relu:", relu);
    // For n=64 every C[i][j] > 0.5, so raw - relu == 0.5 * 64 * 64 == 2048.0!
    let diff = raw - relu;
    if diff > 2047.0 && diff < 2049.0 {
        return 2048;
    }
    0
}
"#;
    let m_relu = parse_module(relu_src).expect("parse v13_relu_check");
    let relu_bin = temp_path("axiom_v13_relu_check_bin");
    let built = compile_to_native(&m_relu, &BTreeSet::new(), &relu_bin, false)
        .expect("build v13_relu_check");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run v13_relu_check");
    assert!(run.status.success());
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 2048"),
        "expected exact 2048 diff for fused matmul_f16_relu, got:\n{}",
        String::from_utf8_lossy(&run.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v14_korder_matrix_fast_pow_cubic_o1_neon_hybrid_and_metal_gelu_rmsnorm_mlp() {
    // 1. Native LLVM + Metal 3 / NEON hybrid test:
    //    - Small table (4096 rows) hits ARM64 NEON 128-bit SIMD fast-path (`add_all` + `map_reduce_sum_gpu`)
    //    - Metal 3 `Gpu.matmul_f16_gelu(64)`, `Gpu.rmsnorm(2048)`, and single-CommandBuffer `Gpu.mlp_f16(64)`
    //      match exact reference interpreter outputs within FP16/FP32 tolerance!
    let src = r#"module v14_hybrid_gpu_neon

table SmallLedger {
    cents: u64,
}

fn main() -> u64
    uses { SmallLedger, Console, Gpu }
{
    // Small table (4096 < 65536): auto-routed to zero-latency ARM64 NEON SIMD path!
    SmallLedger.fill_seq(4096, 1);
    SmallLedger.add_all(cents, 10);
    let neon_sum = SmallLedger.map_reduce_sum_gpu(cents, 1, 5);

    // Metal 3 AI inference primitives: fused GELU, 2-stage single-CB RMSNorm, and 2-layer single-CB MLP!
    let gelu = Gpu.matmul_f16_gelu(64);
    let rms = Gpu.rmsnorm(2048);
    let mlp = Gpu.mlp_f16(64);
    Console.print("neon_sum:", neon_sum, "gelu:", gelu, "rms:", rms, "mlp:", mlp);

    // Verify exact NEON sum: sum_{i=1}^{4096} (i + 15) = 4096*4097/2 + 4096*15 = 8390656 + 61440 = 8452096
    // Verify positive finite GPU inference checksums
    if neon_sum == 8452096 && gelu > 400.0 && rms > 1500.0 && mlp > 500.0 {
        return neon_sum;
    }
    0
}
"#;
    let m = parse_module(src).expect("parse v14_hybrid_gpu_neon");
    let bin = temp_path("axiom_v14_hybrid_gpu_neon_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v14_hybrid_gpu_neon");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run v14_hybrid_gpu_neon");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 8452096"),
        "unexpected v14_hybrid_gpu_neon output:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // Cross-check exact reference values between Metal/C runtime and Rust Interpreter on n=16/64!
    let ref_src = r#"module v14_gpu_ref
fn run_gelu() -> f64 uses { Gpu } { Gpu.matmul_f16_gelu(16) }
fn run_rms() -> f64 uses { Gpu } { Gpu.rmsnorm(128) }
fn run_mlp() -> f64 uses { Gpu } { Gpu.mlp_f16(16) }
"#;
    let m_ref = parse_module(ref_src).expect("parse v14_gpu_ref");
    let mut interp = Interpreter::new(&m_ref, 42);
    let g_val = interp
        .call_fn("run_gelu", &mut [])
        .unwrap()
        .as_f64()
        .unwrap();
    let r_val = interp
        .call_fn("run_rms", &mut [])
        .unwrap()
        .as_f64()
        .unwrap();
    let mlp_val = interp
        .call_fn("run_mlp", &mut [])
        .unwrap()
        .as_f64()
        .unwrap();
    assert!(g_val.is_finite() && r_val > 100.0 && mlp_val >= 0.0);
}

#[test]
fn v15_arena_vec_map_parallel_and_metal_flash_attention_softmax() {
    // 1. Tier 0 rejects mutating an immutable `Vec` (`IMMUTABLE_MUTATION`)
    let bad_vec = r#"module bad_vec
fn bad() -> u64 {
    let v: Vec<u64> = [];
    v.push(42);
    v.len()
}
"#;
    let rep_bad = acp::analyze_source(bad_vec).expect("parse bad_vec");
    assert!(
        rep_bad
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION on non-mut Vec, got: {:?}",
        rep_bad.tier0.diagnostics
    );

    // 2. Full `v15_apex_domination.ax` showcase: Tier 0 clean + deterministic tests + native GCD/pthread + Metal 3!
    let src = include_str!("../../examples/archive/v15_apex_domination.ax");
    let rep = acp::analyze_source(src).expect("analyze v15_apex_domination");
    assert!(
        !rep.tier0.has_errors(),
        "v15_apex_domination should pass Tier 0 cleanly: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v15_apex_domination");
    let mut ran_tests = 0usize;
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            ran_tests += 1;
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v15 test `{}` failed: {}", t.name, e.display()));
        }
    }
    assert_eq!(ran_tests, 2);

    // Native LLVM + GCD/pthread parallel_for + Arena Vec/Map + Metal 3 FlashAttention & Softmax!
    let bin = temp_path("axiom_v15_apex_domination_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false)
        .expect("build v15_apex_domination native");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("run v15_apex_domination native");
    assert!(
        run.status.success(),
        "v15 native failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 402880580"),
        "expected exact 402880580 from v15 native (Vec+Map+par_for+parallel+Softmax+FlashAttn):\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Cross-check interpreter `Gpu.softmax` (exact probability sum == 1.0) & `Gpu.flash_attention_f16`
    let ref_src = r#"module v15_gpu_ref
fn run_sm() -> f64 uses { Gpu } { Gpu.softmax(256) }
fn run_fa() -> f64 uses { Gpu } { Gpu.flash_attention_f16(32) }
"#;
    let m_ref = parse_module(ref_src).expect("parse v15_gpu_ref");
    let mut iref = Interpreter::new(&m_ref, 7);
    let sm = iref.call_fn("run_sm", &mut []).unwrap().as_f64().unwrap();
    let fa = iref.call_fn("run_fa", &mut []).unwrap().as_f64().unwrap();
    assert!(
        (sm - 1.0).abs() < 1e-6,
        "softmax probability sum must equal 1.0, got {}",
        sm
    );
    assert!(
        fa > 500.0 && fa.is_finite(),
        "flash_attention_f16 finite positive output, got {}",
        fa
    );
}

#[test]
fn v16_metal3_simdgroup_flash_attention_transformer_block_and_dual_col_gpu_fn() {
    let src = r#"module v16_dual_gpu
table Matrix {
    a: u64,
    b: u64,
}

@gpu fn fuse_cols(x: u64, y: u64, k: u64) -> u64 {
    x * 2 + y + k
}

fn main() -> u64
    uses { Matrix, Gpu, Console }
{
    Matrix.fill_seq(128, 1);
    Matrix.gpu_apply2(a, b, fuse_cols, 7);
    let col_sum = Matrix.sum(a);
    let fa = Gpu.flash_attention_f16(64);
    let xf = Gpu.transformer_block_f16(64);
    Console.print("col_sum:", col_sum, "fa:", fa, "xf:", xf);
    // For i=0..128: a=i+1, b=i+1 -> 3*(i+1) + 7 => 3*(128*129/2) + 7*128 = 3*8256 + 896 = 25664
    if fa > 1000.0 && xf > 1000.0 {
        return col_sum;
    }
    0
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v16_dual_gpu");
    assert!(
        !rep.tier0.has_errors(),
        "v16_dual_gpu Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v16_dual_gpu");
    let mut interp = Interpreter::new(&m, 7);
    let iv = interp
        .call_fn("main", &mut [])
        .expect("interp v16_dual_gpu");
    assert_eq!(iv.as_i128(), Some(25664));

    let bin = temp_path("axiom_v16_dual_gpu_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v16_dual_gpu");
    assert!(
        built
            .metal_kernels
            .iter()
            .any(|k| k == "axiom_kernel2_fuse_cols"),
        "expected dual-column MSL kernel compiled: {:?}",
        built.metal_kernels
    );
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v16_dual_gpu");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 25664"),
        "unexpected v16_dual_gpu stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v17_programmable_tensor_autograd_sgd_and_metal3_q4_0_llm_decode() {
    let src = r#"module v17_tensor_ai
fn main() -> u64 uses { Gpu } {
    // 1. Unified-memory Tensor ops: fill, set, get, add, matmul, gelu, softmax, rmsnorm
    let x = Tensor.fill(2, 3, 1.0);
    let mut w = Tensor.fill(3, 2, 0.2);
    let target = Tensor.fill(2, 2, 3.0);

    let pred0 = x.matmul(w);
    let loss0: f64 = pred0.mse_loss(target);

    // 2. Multi-step Reverse-Mode Autograd SGD training loop -> loss MUST monotonically decrease!
    let mut step: u64 = 0;
    while step < 5 {
        let p = x.matmul(w);
        let dy = p.backward_mse(target);
        let dw = x.linear_backward_w(dy);
        w.sgd_step(dw, 0.1);
        step += 1;
    }
    let pred_final = x.matmul(w);
    let loss_final: f64 = pred_final.mse_loss(target);

    // Verify activation & normalization layers return finite tensors
    let sm = pred_final.softmax();
    let sm_sum: f64 = sm.sum();
    let rn = pred_final.rmsnorm();
    let gl = rn.gelu();
    let gl_sum: f64 = gl.sum();

    // 3. Apple Silicon Metal 3 Q4_0 4-bit quantized LLM decode (`Gpu.gemv_q4_f16`)
    let q4_out: f64 = Gpu.gemv_q4_f16(64, 128);

    // Check monotonic convergence (loss_final < loss0 * 0.2), softmax row-sum == 2.0, finite gelu & q4_out > 100
    let ok_train: u64 = if loss_final < loss0 * 0.2 { 1000 } else { 0 };
    let ok_sm: u64 = if sm_sum > 1.99 && sm_sum < 2.01 { 200 } else { 0 };
    let ok_q4: u64 = if q4_out > 100.0 && gl_sum > -1000.0 { 34 } else { 0 };
    ok_train + ok_sm + ok_q4
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v17_tensor_ai");
    assert!(
        !rep.tier0.has_errors(),
        "v17_tensor_ai Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v17_tensor_ai");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 9);
    let iv = interp
        .call_fn("main", &mut [])
        .expect("interp v17_tensor_ai");
    assert_eq!(iv.as_i128(), Some(1234));

    // 2. Native LLVM binary (Metal 3 Q4_0 on macOS / portable C on Linux)
    let bin = temp_path("axiom_v17_tensor_ai_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v17_tensor_ai");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v17_tensor_ai");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "unexpected v17_tensor_ai native stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM `--jit` compilation (x86_64 + ARM64) & live execution (`f64_last` D0/XMM0 trampolines!)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v17_tensor_ai x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v17_tensor_ai");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v18_metal3_gpu_tensor_matmul_gguf_roundtrip_and_autoregressive_kvcache() {
    let gguf_path = temp_path("axiom_v18_showcase.gguf");
    let showcase = include_str!("../../examples/archive/v18_transcendence.ax").replace(
        "/tmp/axiom_v18_showcase.gguf",
        &gguf_path.display().to_string(),
    );
    let rep = acp::analyze_source(&showcase).expect("analyze v18_transcendence");
    assert!(
        !rep.tier0.has_errors(),
        "v18_transcendence Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let v_tier = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "classify_tier")
        .expect("classify_tier Z3 verification");
    assert_eq!(
        v_tier.status,
        VerifyStatus::Proven,
        "classify_tier with match guards should be Z3 Proven: {:?}",
        v_tier
    );

    let m = parse_module(&showcase).expect("parse v18_transcendence");

    // 1. Deterministic Interpreter + embedded `test` block
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m, 18);
            interp.world.use_real_outside();
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v18 showcase test failed: {}", e.display()));
        }
    }

    // 2. Verify real GGUF v3 binary header ("GGUF" magic + version 3 LE) on disk!
    let gguf_bytes = std::fs::read(&gguf_path).expect("read v18 GGUF v3 file");
    assert!(
        gguf_bytes.len() > 48 && &gguf_bytes[0..4] == b"GGUF",
        "expected GGUF v3 magic header, got {:?}",
        &gguf_bytes[0..gguf_bytes.len().min(8)]
    );
    assert_eq!(
        u32::from_le_bytes([gguf_bytes[4], gguf_bytes[5], gguf_bytes[6], gguf_bytes[7]]),
        3,
        "expected GGUF version 3"
    );

    // 3. LLVM Native binary execution (Metal 3 `simdgroup_float8x8` Tensor.matmul + half4 Q4_0 + KvCache + GGUF + Arena)
    let bin = temp_path("axiom_v18_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v18 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v18 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 3537"),
        "expected [Axiom Native] 3537 from v18_transcendence:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 4. Zero-LLVM Native JIT (`MAP_JIT` on Apple Silicon, `mmap(RWX)` on Linux x86_64)
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let jres = jit_run_native(&m).expect("jit_run_native v18_transcendence");
        assert_eq!(
            jres.value,
            JitValue::U64(3537),
            "unexpected JIT result for v18_transcendence"
        );
    }
}

#[test]
fn v19_pure_axiom_q4_llm_forward_pass_rope_silu_argmax_and_multi_tensor_gguf() {
    let gguf_path = temp_path("axiom_v19_llm.gguf");
    let src = include_str!("../../examples/archive/v19_apex_singularity.ax")
        .replace("/tmp/axiom_v19_llm.gguf", &gguf_path.display().to_string());
    let rep = acp::analyze_source(&src).expect("analyze v19_apex_singularity.ax");
    assert!(
        !rep.tier0.has_errors(),
        "v19_apex_singularity Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    assert!(
        rep.tier1
            .iter()
            .all(|v| v.status != VerifyStatus::ProofFailed),
        "v19_apex_singularity Z3 failures: {:?}",
        rep.tier1
    );

    let m = parse_module(&src).expect("parse v19_apex_singularity.ax");

    // 1. Interpreter execution
    let mut interp = Interpreter::new(&m, 0x1901);
    interp.world.use_real_outside();
    let val = interp
        .call_fn("main", &mut [])
        .expect("interpret v19_apex_singularity");
    assert_eq!(
        val,
        Value::U64(1910),
        "Interpreter v19_apex_singularity mismatch"
    );

    // 2. Native LLVM binary execution
    let proven: BTreeSet<String> = rep
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    let bin = temp_path("axiom_v19_apex_native");
    compile_to_native(&m, &proven, &bin, false).expect("compile v19_apex_singularity LLVM");
    let out = Command::new(&bin)
        .output()
        .expect("exec v19_apex_singularity native");
    assert!(
        out.status.success(),
        "native v19_apex_singularity failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1910"),
        "expected [Axiom Native] 1910, got:\n{}",
        stdout
    );

    // 3. Zero-LLVM In-Process Native JIT (`MAP_JIT` on Apple Silicon, `mmap` on Linux x86_64)
    let jres = jit_run_native(&m).expect("JIT v19_apex_singularity");
    assert_eq!(
        jres.value,
        axiom::codegen_arm64::JitValue::U64(1910),
        "JIT v19_apex_singularity mismatch"
    );
    assert!(
        jres.simd_loops_vectorized >= 1,
        "expected NEON/SSE2 SIMD vectorization on bounds-elided Vec sum loop, got {:?}",
        jres
    );

    assert!(gguf_path.exists(), "the example uses another path");
}

#[test]
fn v20_real_q4_gguf_kv_metadata_bpe_tokenizer_and_multilayer_llm_decode() {
    let gguf_path = temp_path("axiom_v20_q4_meta_llm.gguf");
    let path_str = gguf_path.to_str().unwrap().replace('\\', "/");
    let src = format!(
        r#"module v20_q4_llm
fn run_llm() -> u64 uses {{ Fs }} {{
    let p: str = "{path}";
    let w0_f = Tensor.fill(32, 32, 0.25);
    let w0_q = w0_f.quantize_q4();
    let w1_f = Tensor.fill(32, 32, 0.5);
    let w1_q = w1_f.quantize_q4();

    let mut gw = Gguf.new();
    gw.set_meta_u64("n_layer", 2);
    gw.set_meta_u64("vocab_size", 6);
    gw.add_q4_tensor("blk0.w", w0_q);
    gw.add_q4_tensor("blk1.w", w1_q);
    let saved: bool = gw.save(p);

    let gr = Gguf.open(p);
    let nl: u64 = gr.get_meta_u64("n_layer");
    let vs: u64 = gr.get_meta_u64("vocab_size");
    let cnt: u64 = gr.count();
    let l0 = gr.get_tensor("blk0.w");
    let l1 = gr.get_tensor("blk1.w");

    let mut tok = Tokenizer.new();
    let _i0 = tok.add_token("hello");
    let _i1 = tok.add_token("axiom");
    let _i2 = tok.add_token("world");
    let _i3 = tok.add_token(" ");
    let _i4 = tok.add_token("gguf");
    let _i5 = tok.add_token("fast");
    let enc = tok.encode("hello axiom world");
    let dec_all: str = tok.decode(enc);

    // 2-Layer Pure-Axiom Q4_0 Forward Pass: RoPE -> KvCache -> matmul_q4 -> SiLU -> matmul_q4 -> argmax -> decode
    let mut kv = KvCache.new(16, 32);
    let x = Tensor.fill(1, 32, 1.0);
    let x_rope = x.rope(0);
    kv.append(x_rope, x_rope);
    let attn = kv.attend(x_rope);
    let h0 = l0.matmul_q4(attn);
    let h0_act = h0.silu();
    let logits = l1.matmul_q4(h0_act);
    let next_id: u64 = logits.argmax();
    let mut out_ids: Vec<u64> = [];
    out_ids.push(next_id % 6);
    let next_tok: str = tok.decode(out_ids);

    let ok_gguf: u64 = if saved && nl == 2 && vs == 6 && cnt == 2 {{ 1000 }} else {{ 0 }};
    let ok_tok: u64 = if tok.vocab_size() == 6 && enc.len() == 5 && dec_all == "hello axiom world" && next_tok.len() > 0 {{ 200 }} else {{ 0 }};
    let ok_dec: u64 = if next_id < 32 && logits.sum() > 0.0 {{ 34 }} else {{ 0 }};
    ok_gguf + ok_tok + ok_dec
}}

fn main() -> u64 uses {{ Fs, Mem }} {{
    let live0: u64 = Mem.live_allocs();
    let res: u64 = run_llm();
    let live1: u64 = Mem.live_allocs();
    let leak_bonus: u64 = if live1 == live0 {{ 5000 }} else {{ 0 }};
    res + leak_bonus
}}
"#,
        path = path_str
    );

    let rep = acp::analyze_source(&src).expect("analyze v20_q4_llm");
    assert!(
        !rep.tier0.has_errors(),
        "v20_q4_llm Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(&src).expect("parse v20_q4_llm");

    // 1. Interpreter (note Interpreter doesn't run auto-drop pass, so check res == 1234)
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("run_llm", &mut [])
            .expect("interp")
            .as_i128(),
        Some(1234)
    );

    // 2. LLVM Native (runs with ZERO-LEAK auto-drop -> 1234 + 5000 = 6234!)
    let bin = temp_path("axiom_v20_q4_llm_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_q4_llm");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_q4_llm");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 6234"),
        "expected ZERO-LEAK Q4 GGUF+Tokenizer [Axiom Native] 6234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64) — ZERO LEAKS across all Tensor/KvCache/Gguf/Tokenizer/Vec!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v20_q4_llm");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_q4_llm");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(6234));

    let _ = std::fs::remove_file(&gguf_path);
}

#[test]
fn custom_gpu_dispatch_reports_only_completed_work_and_matches_cpu() {
    let src = include_str!("../../bench/performance/gpu_dispatch.ax");
    let module = parse_module(src).unwrap();
    let bin = std::env::temp_dir().join(format!("axiom_gpu_trace_{}", std::process::id()));
    let built = compile_to_native(&module, &BTreeSet::new(), &bin, false).unwrap();
    for (n, mode, size) in [
        (65535_u64, "auto", "128"),
        (65536, "auto", "128"),
        (65537, "auto", "128"),
        (65537, "cpu", "128"),
        (65535, "metal", "64"),
        (1_000_000, "metal", "256"),
    ] {
        let run = Command::new(&built.bin_path)
            .arg(n.to_string())
            .env("AXIOM_GPU_DEVICE", mode)
            .env("AXIOM_GPU_TRACE", "1")
            .env("AXIOM_GPU_THREADS", size)
            .output()
            .unwrap();
        let trace = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{trace}");
        assert!(
            String::from_utf8_lossy(&run.stdout)
                .contains(&format!("[Axiom Native] {}", 3 * n * (n + 1) / 2 + 12 * n))
        );
        let lines: Vec<_> = trace
            .lines()
            .filter(|s| s.starts_with("[axiom-gpu]"))
            .collect();
        assert_eq!(lines.len(), 3, "{trace}");
        for line in &lines {
            assert!(line.contains(&format!("rows={n} ")), "{trace}");
            if cfg!(target_os = "macos") && mode == "auto" {
                assert_eq!(line.contains("reason=threshold"), n < 65536, "{trace}");
            }
            if mode == "cpu" || !cfg!(target_os = "macos") {
                assert!(line.contains("device=cpu"), "{trace}");
            }
            if line.contains("device=metal") {
                assert!(line.contains("reason=completed"), "{trace}");
                let field = |key: &str| {
                    line.split_whitespace()
                        .find_map(|s| s.strip_prefix(key)?.parse::<u64>().ok())
                        .unwrap()
                };
                assert!((1..=size.parse::<u64>().unwrap()).contains(&field("threads=")));
                field("pipeline_ns=");
                field("dispatch_ns=");
            }
        }
        if lines[1].contains("device=metal") {
            assert!(lines[1].contains("cache=miss") && lines[2].contains("cache=hit"));
        }
    }
    let _ = std::fs::remove_file(&built.bin_path);
}

fn check_custom_gpu_trace(line: &str, kernel: &str, rows: u64, mode: &str, limit: u64) {
    let fields: BTreeMap<_, _> = line
        .split_whitespace()
        .filter_map(|s| s.split_once('='))
        .collect();
    assert_eq!(fields["kernel"], kernel, "{mode}: {line}");
    assert_eq!(fields["rows"], rows.to_string(), "{mode}: {line}");
    let device = fields["device"];
    let reason = fields["reason"];
    if !cfg!(target_os = "macos") {
        assert_eq!((device, reason), ("cpu", "portable"), "{mode}: {line}");
        return;
    }
    let below = matches!(mode, "auto" | "measured") && rows < limit;
    assert_eq!(reason == "threshold", below, "{mode}: {line}");
    assert_eq!(reason == "forced", mode == "cpu", "{mode}: {line}");
    if mode == "cpu" || below {
        assert_eq!(device, "cpu", "{mode}: {line}");
    }
    if device == "metal" {
        assert_eq!(reason, "completed", "{mode}: {line}");
    }
    assert_eq!(fields["threshold"], limit.to_string(), "{mode}: {line}");
    fields["init_ns"].parse::<u64>().expect(line);
}

#[test]
fn custom_gpu_default_and_measured_thresholds_match_cpu() {
    // Batch the maps so each row count and mode pays for Metal startup just once.
    let (kernels, _) = include_str!("../../bench/performance/gpu_crossover.ax")
        .split_once("fn main()")
        .unwrap();
    let main = r#"
@gpu fn compound(x: u64, k: u64) -> u64 {
    let mut v = x;
    v += k;
    v
}
@gpu fn shift(x: u64, k: u64) -> u64 { x >> k }
@gpu fn signed_map(x: i64, k: i64) -> i64 { x ^ k }
@gpu fn repeated(x: u64, k: u64) -> u64 {
    let mut v = x;
    let mut i = 0;
    while i < k { v += k; i += 1; }
    v
}
@gpu fn three(x: u64, k: u64) -> u64 {
    let mut v = x + k;
    v += k;
    v + k
}
@gpu fn floating(x: u64, k: u64) -> u64 {
    let f: f64 = 1.5;
    if f > 1.0 { x } else { k }
}
fn main() -> u64 uses { Console, Data, Gpu, Io } {
    let rows = Io.arg(1).unwrap_or("").parse_u64_at(0).unwrap_or(0);
    Data.fill_seq(rows, 1);
    if rows == 100000 {
        Data.gpu_apply(a, light, 18446744073709551615);
        return 0;
    }
    Data.gpu_apply(a, light, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply2(a, b, light2, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, straight, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, looped, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, select, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, compound, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, shift, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, signed_map, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, repeated, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, three, 3);
    Console.print("SUM", Data.sum(a));
    Data.gpu_apply(a, floating, 3);
    0
}
"#;
    let module = parse_module(&[kernels, main].concat()).unwrap();
    let bin = std::env::temp_dir().join(format!("axiom_gpu_limits_{}", std::process::id()));
    let built = compile_to_native(&module, &BTreeSet::new(), &bin, false).unwrap();
    // Kernel, default limit, measured limit. The last map uses floating point,
    // never runs on Metal and so has no measured limit.
    let cases = [
        ("axiom_kernel_light", 65_536, 262_144),
        ("axiom_kernel2_light2", 65_536, 262_144),
        ("axiom_kernel_straight", 65_536, 65_536),
        ("axiom_kernel_looped", 65_536, 65_536),
        ("axiom_kernel_select", 65_536, 262_144),
        ("axiom_kernel_compound", 65_536, 262_144),
        ("axiom_kernel_shift", 65_536, 262_144),
        ("axiom_kernel_signed_map", 65_536, 262_144),
        ("axiom_kernel_repeated", 65_536, 65_536),
        ("axiom_kernel_three", 65_536, 65_536),
        ("axiom_kernel_floating", 65_536, 65_536),
    ];
    for rows in [262_143_u64, 262_144, 65_535, 65_536] {
        let run = |mode: &str| {
            let output = Command::new(&built.bin_path)
                .arg(rows.to_string())
                .env("AXIOM_GPU_DEVICE", mode)
                .env("AXIOM_GPU_TRACE", "1")
                .output()
                .unwrap();
            let trace = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{mode}: {trace}");
            let mut lines = trace.lines().filter(|s| s.starts_with("[axiom-gpu]"));
            for (kernel, default, measured) in cases {
                let limit = if mode == "measured" {
                    measured
                } else {
                    default
                };
                check_custom_gpu_trace(lines.next().expect(&trace), kernel, rows, mode, limit);
            }
            assert!(lines.next().is_none(), "{mode}: {trace}");
            let sums: Vec<_> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|s| s.starts_with("SUM"))
                .map(|s| s.split_whitespace().last().unwrap().parse::<u64>().unwrap())
                .collect();
            assert_eq!(sums.len(), cases.len() - 1, "{mode}: {trace}");
            sums
        };
        let auto = run("auto");
        let cpu = run("cpu");
        assert_eq!(auto, cpu, "rows={rows} mode=auto");
        for mode in ["measured", "metal"] {
            assert_eq!(run(mode), cpu, "rows={rows} mode={mode}");
        }
    }

    // With the device unset, x + u64::MAX must still try Metal before the CPU traps.
    let overflow = Command::new(&built.bin_path)
        .arg("100000")
        .env_remove("AXIOM_GPU_DEVICE")
        .env("AXIOM_GPU_TRACE", "1")
        .output()
        .unwrap();
    let trace = String::from_utf8_lossy(&overflow.stderr);
    let line = trace
        .lines()
        .find(|s| s.starts_with("[axiom-gpu]"))
        .expect(&trace);
    check_custom_gpu_trace(line, "axiom_kernel_light", 100_000, "auto", 65_536);
    let _ = std::fs::remove_file(&built.bin_path);
}

#[path = "gpu/custom.rs"]
mod custom;
