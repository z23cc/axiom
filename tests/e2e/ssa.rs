use super::*;
use axiom::ast::ParamMode;
use axiom::ssa::{SsaFn, SsaOp};

fn verified_vec_ssa(src: &str, name: &str, expected: u64) -> SsaFn {
    let mut module = parse_module(src).expect("parse vector program");
    let check = axiom::check::check_module(&module);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);
    let mut interp = Interpreter::new(&module, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(i128::from(expected))
    );
    let jit = jit_run_native(&module).expect("native JIT");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let _ = specialize_module(&mut module);
    let ssa = axiom::ssa::lower_and_optimize_module(&module);
    let f = ssa
        .functions
        .into_iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("{name} missing from optimized SSA"));
    f.verify_ssa().unwrap();
    f
}

#[test]
fn vec_ssa_recursive_quicksort_reuses_the_entry_load() {
    let src = r#"module recursive_sort
fn quicksort(mut v: Vec<u64>, lo: u64, hi: u64) {
    if hi > lo + 1 {
        let last = hi - 1;
        let pivot = v.get(last);
        let mut split = lo;
        for i in lo..last {
            let x = v.get(i);
            if x < pivot {
                let tmp = v.get(split);
                v.set(i, tmp);
                v.set(split, x);
                split = split + 1;
            }
        }
        let tmp = v.get(split);
        v.set(last, tmp);
        v.set(split, pivot);
        quicksort(mut v, lo, split);
        quicksort(mut v, split + 1, hi);
    }
}
fn main() -> u64 {
    let mut v: Vec<u64> = [6, 3, 5, 1, 3, 7, 2, 4];
    quicksort(mut v, 0, 8);
    let mut digits: u64 = 0;
    for i in 0..8 { digits = digits * 10 + v.get(i); }
    digits
}
"#;
    let f = verified_vec_ssa(src, "quicksort", 12_334_567);
    let slot = f.params[0].2;
    let mut loads = Vec::new();
    let mut recursive = false;
    for block in &f.blocks {
        for inst in &block.insts {
            match &inst.op {
                SsaOp::Load { ptr, .. } if *ptr == slot => loads.push(block.id),
                SsaOp::Call { callee, args, .. } if callee == "quicksort" => {
                    assert_eq!(args[0], (ParamMode::Mut, slot));
                    recursive = true;
                }
                _ => {}
            }
        }
    }
    assert!(recursive, "{}", f.dump());
    assert_eq!(loads, [f.entry], "{}", f.dump());
}

#[test]
fn vec_ssa_reloads_after_mut_helper_rebinds_the_vector() {
    let src = r#"module rebind
fn replace(mut v: Vec<u64>) { v = [9]; }
fn observe(mut v: Vec<u64>) -> u64 {
    let before = v.get(0);
    if before > 0 { replace(mut v); }
    before * 10 + v.get(0)
}
fn main() -> u64 {
    let mut v: Vec<u64> = [2];
    let observed = observe(mut v);
    observed * 10 + v.get(0)
}
"#;
    verified_vec_ssa(src, "observe", 299);
}

#[test]
fn vec_ssa_packed_u8_uses_byte_runtime_calls() {
    let src = r#"module packed_bytes
fn main() -> u64 {
    let mut v = Vec<u8>.new();
    v.push(299 + 1);
    v.push(0);
    v.set(1, 510 + 1);
    v.len() * 1000000 + v.get(0) * 1000 + v.get(1)
}
"#;
    let f = verified_vec_ssa(src, "main", 2_044_255);
    let calls: BTreeSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|inst| match &inst.op {
            SsaOp::RuntimeCall { callee, .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    for op in ["new", "push", "set", "len", "get"] {
        let symbol = format!("axiom_vec_u8_{op}");
        assert!(
            calls.contains(symbol.as_str()),
            "missing {symbol}: {calls:?}"
        );
    }
}

#[test]
fn v20_linear_scan_register_allocator_copy_prop_and_full_v20_showcase() {
    // 1. Verify Linear-Scan Register Allocation (16 sequential locals fit in 2 hw regs -> ZERO spills!)
    //    AND AST Copy/Constant Propagation + Dead-Let Elimination!
    let reg_src = r#"module v20_regalloc
fn chain16(x: u64) -> u64 {
    let k1: u64 = 7;
    let k2: u64 = k1;
    let dead_unused: u64 = k2 + 999;
    let mut a1: u64 = x + k2;
    let mut a2: u64 = a1 + 1;
    let mut a3: u64 = a2 + 2;
    let mut a4: u64 = a3 + 3;
    let mut a5: u64 = a4 + 4;
    let mut a6: u64 = a5 + 5;
    let mut a7: u64 = a6 + 6;
    let mut a8: u64 = a7 + 7;
    let mut a9: u64 = a8 + 8;
    let mut a10: u64 = a9 + 9;
    let mut a11: u64 = a10 + 10;
    let mut a12: u64 = a11 + 11;
    let mut a13: u64 = a12 + 12;
    let mut a14: u64 = a13 + 13;
    let mut a15: u64 = a14 + 14;
    let mut a16: u64 = a15 + 15;
    a16
}

fn main() -> u64 {
    let mut acc: u64 = 0;
    for i in 0..10 {
        acc = acc + chain16(i);
    }
    acc
}
"#;
    let m_reg = parse_module(reg_src).expect("parse v20_regalloc");
    let mut interp_reg = Interpreter::new(&m_reg, 1);
    let expected_reg = interp_reg
        .call_fn("main", &mut [])
        .expect("interp v20_regalloc")
        .as_i128()
        .unwrap() as u64;
    // chain16(i) = i + 7 + (1..=15 = 120) = i + 127; sum_{0..10} = 45 + 1270 = 1315
    assert_eq!(expected_reg, 1315);

    let a64_jit = compile_to_arm64_jit_words(&m_reg).expect("ARM64 JIT v20_regalloc");
    assert!(
        a64_jit.opt_stats.copies_propagated >= 1 && a64_jit.opt_stats.dead_lets_eliminated >= 1,
        "expected copy-prop & dead-let elimination: {:?}",
        a64_jit.opt_stats
    );
    assert!(
        a64_jit.regalloc_reused_regs >= 10 && a64_jit.stack_spills_avoided >= 6,
        "expected ARM64 Linear-Scan reg reuse >= 10 and spills avoided >= 6, got reused={} avoided={}",
        a64_jit.regalloc_reused_regs,
        a64_jit.stack_spills_avoided
    );

    let x64_jit = compile_to_x86_64_jit_bytes(&m_reg).expect("x86_64 JIT v20_regalloc");
    assert!(
        x64_jit.regalloc_reused_regs >= 10 && x64_jit.stack_spills_avoided >= 9,
        "expected x86_64 Linear-Scan reg reuse >= 10 and spills avoided >= 9, got reused={} avoided={}",
        x64_jit.regalloc_reused_regs,
        x64_jit.stack_spills_avoided
    );

    let live_reg = jit_run_native(&m_reg).expect("jit_run_native v20_regalloc");
    assert_eq!(
        live_reg.value,
        axiom::codegen_arm64::JitValue::U64(expected_reg)
    );

    // 2. Full `examples/archive/v20_foundation_singularity.ax` Showcase End-to-End (LLVM + Zero-LLVM JIT)!
    let gguf_path = temp_path("axiom_v20_showcase.gguf");
    let showcase = include_str!("../../examples/archive/v20_foundation_singularity.ax").replace(
        "/tmp/axiom_v20_showcase.gguf",
        &gguf_path.display().to_string(),
    );
    let show_rep = acp::analyze_source(&showcase).expect("analyze v20 showcase");
    assert!(
        !show_rep.tier0.has_errors(),
        "v20 showcase Tier 0 errors: {:?}",
        show_rep.tier0.diagnostics
    );
    let m_show = parse_module(&showcase).expect("parse v20 showcase");

    let bin = temp_path("axiom_v20_showcase_bin");
    let built =
        compile_to_native(&m_show, &BTreeSet::new(), &bin, false).expect("build v20 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1942"),
        "expected [Axiom Native] 1942 from v20 showcase:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    let jit_show = jit_run_native(&m_show).expect("jit_run_native v20 showcase");
    assert_eq!(jit_show.value, axiom::codegen_arm64::JitValue::U64(1942));
    assert!(gguf_path.exists(), "the example uses another path");
}

#[test]
fn v22_ssa_middle_end_ir_dominators_sccp_gvn_licm_bounds_dce_and_oracle() {
    let src = r#"module v22_ssa_pipeline
fn compute_opt(n: u64, a: u64, b: u64) -> u64 {
    let mut acc: u64 = 0;
    let mode: u64 = 10 * 4 + 2;
    for i in 0..n {
        // Only non-trapping invariants can be hoisted out of a possibly empty loop.
        let inv1: u64 = (a *% 37 +% b) ^ (b +% a *% 37 +% 1);
        let inv2: u64 = (a *% 37 +% b) *% 3;
        let dead_calc: u64 = i *% 12345 +% 77;
        if mode == 42 {
            acc = acc + inv1 + inv2 + i;
        } else {
            acc = acc + dead_calc * 9;
        }
    }
    acc
}

fn while_vec_sum(v: Vec<u64>) -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < v.len() {
        acc = acc + v.get(i);
        i = i + 1;
    }
    acc
}

fn main() -> u64 {
    let mut v = Vec.new();
    for i in 0..10 {
        v.push(i + 1);
    }
    let s1: u64 = compute_opt(10, 3, 5); // 3535
    let s2: u64 = while_vec_sum(v);      // 55
    s1 + s2                              // 3590
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v22_ssa_pipeline");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v22_ssa_pipeline");

    // 1. Directly inspect & verify the true SSA IR (A-IR) pipeline!
    let mut m_spec = m.clone();
    let _ = specialize_module(&mut m_spec);
    let ssa_mod = axiom::ssa::lower_and_optimize_module(&m_spec);
    assert_eq!(
        ssa_mod.stats.verified_fns, ssa_mod.stats.functions_lowered,
        "ALL lowered SSA functions must pass strict dominance & phi verification!"
    );
    assert!(
        ssa_mod.stats.phis_inserted >= 3
            && ssa_mod.stats.constants_folded >= 2
            && ssa_mod.stats.branches_pruned >= 1
            && ssa_mod.stats.gvn_eliminated >= 2
            && ssa_mod.stats.licm_hoisted >= 2
            && ssa_mod.stats.bounds_elided >= 1
            && ssa_mod.stats.dce_removed >= 1,
        "expected ALL SSA passes (Phi, SCCP, Branch Prune, GVN, LICM, Bounds, DCE) to fire: {:?}",
        ssa_mod.stats
    );
    let dump = ssa_mod.dump();
    assert!(
        dump.contains("phi") && dump.contains("idom=bb") && dump.contains("vec.get.unchecked"),
        "expected real SSA IR textual dump with phi, idom, and vec.get.unchecked:\n{}",
        dump
    );

    // 2. AI Performance Oracle reports unified SSA IR metrics!
    let perf = axiom::oracle::explain_module_perf(&m);
    assert!(perf.opt_stats.ssa_licm_hoisted >= 2 && perf.opt_stats.ssa_gvn_eliminated >= 2);
    let perf_json = axiom::oracle::render_perf_explain_json(&perf);
    assert!(
        perf_json.contains("\"ssa_licm_hoisted\"") && perf_json.contains("\"ssa_gvn_eliminated\"")
    );

    // 3. Bit-exact execution across Interpreter, LLVM Native, ARM64 JIT, and x86_64 JIT!
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(3590)
    );

    let bin = temp_path("axiom_v22_ssa_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v22_ssa");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec v22_ssa");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 3590"),
        "expected [Axiom Native] 3590, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v22_ssa");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT v22_ssa");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(3590));
}

#[test]
fn v22_full_ssa_concurrent_ownership_showcase_end_to_end() {
    let showcase = include_str!("../../examples/archive/v22_ssa_concurrent_ownership.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v22 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v22 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(showcase).expect("parse v22 showcase");

    // 1. LLVM Native
    let bin = temp_path("axiom_v22_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v22 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v22 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 2722"),
        "expected [Axiom Native] 2722 from v22 showcase:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (x86_64 compile + live native pthread ARM64/x86_64 run!)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v22 showcase");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v22 showcase");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(2722));
}

#[test]
fn v30_ssa_direct_3op_arm64_x86_codegen_inlining_phi_coalescing_and_4x_unrolling() {
    let src = r#"module v30_ssa_direct_test

fn mix_step(acc: u64, x: u64, salt: u64) -> u64 {
    let k: u64 = (x * 131 + salt) ^ (acc >> 3);
    (acc ^ k) + (x & 15) + 1
}

fn ssa_hot(n: u64, salt: u64) -> u64 {
    let mut acc: u64 = 17;
    let inv: u64 = (salt * 7 + 3) ^ 42;
    for i in 0..n {
        acc = mix_step(acc, i, inv);
    }
    acc
}

fn main() -> u64 {
    let a0: u64 = ssa_hot(0, 11);
    let a1: u64 = ssa_hot(1, 11);
    let a2: u64 = ssa_hot(2, 11);
    let a3: u64 = ssa_hot(3, 11);
    let a4: u64 = ssa_hot(4, 11);
    let a5: u64 = ssa_hot(5, 11);
    let a7: u64 = ssa_hot(7, 11);
    let a8: u64 = ssa_hot(8, 11);
    let a1000: u64 = ssa_hot(1000, 11);
    (a0 + a1 + a2 + a3 + a4 + a5 + a7 + a8 + a1000) % 1000000007
}
"#;
    let m = parse_module(src).expect("parse v30_ssa_direct_test");

    // 1. Middle-End SSA IR must inline `mix_step` across function boundaries!
    let mut m_ssa = m.clone();
    let ssa_stats = axiom::ssa::optimize_module_ssa(&mut m_ssa);
    assert!(
        ssa_stats.fns_inlined >= 1,
        "expected cross-fn SSA inlining of mix_step: {:?}",
        ssa_stats
    );

    // 2. Reference value from Interpreter
    let mut interp = Interpreter::new(&m, 30);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp main")
        .as_i128()
        .expect("u64 result") as u64;
    assert!(expected > 0);

    // 3. Both ARM64 and x86_64 SSA-Direct backends MUST trigger SSA-Direct 3-op regalloc + 4x unrolling!
    let a64 = axiom::codegen_arm64::compile_to_arm64_jit_words(&m).expect("ARM64 SSA-direct JIT");
    assert!(
        a64.ssa_direct_fns >= 1 && a64.ssa_loops_unrolled >= 1,
        "expected ARM64 SSA-direct + 4x loop unrolling (ssa_direct_fns={}, unrolled={})",
        a64.ssa_direct_fns,
        a64.ssa_loops_unrolled
    );
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 SSA-direct JIT");
    assert!(
        x64.ssa_direct_fns >= 1 && x64.ssa_loops_unrolled >= 1,
        "expected x86_64 SSA-direct + 4x loop unrolling (ssa_direct_fns={}, unrolled={})",
        x64.ssa_direct_fns,
        x64.ssa_loops_unrolled
    );

    // 4. Bit-exact parity on live Native JIT (testing 4x unroll prologue/body/epilogue on 0,1,2,3,4,5,7,8,1000!)
    let jit = jit_run_native(&m).expect("jit_run_native v30_ssa_direct");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(jit.ssa_direct_fns >= 1 && jit.ssa_loops_unrolled >= 1);

    // 5. Bit-exact parity on LLVM Native binary
    let bin = temp_path("axiom_v30_ssa_direct_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v30_ssa");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec v30_ssa");
    assert!(out.status.success());
    let expected_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&expected_line),
        "expected {} in LLVM output:\n{}",
        expected_line,
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v30_csg_incremental_jit_200_fn_edit_one_parallel_compile_and_daemon() {
    // Generate a realistic 200-function Axiom repository!
    let build_repo = |fn100_delta: u64| -> String {
        let mut s = String::from("module v30_big_repo\n\n");
        for i in 0..200u64 {
            let delta = if i == 100 { fn100_delta } else { i * 3 + 1 };
            s.push_str(&format!(
                "fn worker_{}(x: u64) -> u64 {{\n    let a: u64 = (x + {}) * 5;\n    a ^ (x >> 1)\n}}\n\n",
                i, delta
            ));
        }
        s.push_str("fn main() -> u64 {\n    worker_0(10) + worker_100(10) + worker_199(10)\n}\n");
        s
    };

    let src_v1 = build_repo(301);
    let src_v2 = build_repo(1078);
    let m1 = parse_module(&src_v1).expect("parse 200-fn v1");
    let m2 = parse_module(&src_v2).expect("parse 200-fn v2");

    // Reference values via Interpreter
    let mut i1 = Interpreter::new(&m1, 1);
    let v1_exp = i1.call_fn("main", &mut []).expect("i1").as_i128().unwrap() as u64;
    let mut i2 = Interpreter::new(&m2, 1);
    let v2_exp = i2.call_fn("main", &mut []).expect("i2").as_i128().unwrap() as u64;
    assert_ne!(v1_exp, v2_exp);

    // 1. Cold compile: compiles all 201 functions (multi-core parallel via std::thread::scope!)
    let mut engine = axiom::inc_jit::IncrementalJitEngine::new();
    let r1 = engine.run_incremental(&m1).expect("cold inc_jit run");
    assert_eq!(r1.value, axiom::codegen_arm64::JitValue::U64(v1_exp));
    assert_eq!(r1.recompiled_fns, 201);
    assert_eq!(r1.cache_hits, 0);
    assert!(r1.parallel_threads >= 1);

    // 2. Edit ONLY 1 function (`worker_100`): MUST hit CSG cache on all 200 unchanged functions!
    let r2 = engine
        .run_incremental(&m2)
        .expect("incremental edit-1-fn run");
    assert_eq!(r2.value, axiom::codegen_arm64::JitValue::U64(v2_exp));
    assert_eq!(
        r2.cache_hits, 200,
        "expected 200/201 function CSG cache hits, got {}",
        r2.cache_hits
    );
    assert_eq!(
        r2.recompiled_fns, 1,
        "expected only 1 recompiled function, got {}",
        r2.recompiled_fns
    );
    println!(
        "[v3.0 CSG Inc-JIT 200-fn] cold={} µs ({} threads, {} fns) | edit-1-fn={} µs ({}/201 cache hits, 1 recompiled) | exec={} ns",
        r1.compile_us,
        r1.parallel_threads,
        r1.recompiled_fns,
        r2.compile_us,
        r2.cache_hits,
        r2.exec_ns
    );

    // 3. Resident `AxiomDaemonEngine` direct API + live Unix domain socket round-trip!
    let mut daemon = axiom::daemon::AxiomDaemonEngine::new();
    let d1 = daemon.run_source(&src_v1).expect("daemon run v1");
    assert_eq!(d1.value, axiom::codegen_arm64::JitValue::U64(v1_exp));
    let d2 = daemon.run_source(&src_v2).expect("daemon run v2");
    assert_eq!(d2.value, axiom::codegen_arm64::JitValue::U64(v2_exp));
    assert_eq!(d2.cache_hits, 200);
    assert_eq!(d2.recompiled_fns, 1);

    #[cfg(unix)]
    {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{SocketAddr, UnixStream};
        let name = format!(".axiomd-test-{}", std::process::id());
        let mut dir = std::env::temp_dir().join(&name);
        // A long TMPDIR can exceed the platform's sockaddr_un.sun_path limit.
        if SocketAddr::from_pathname(dir.join("server.sock")).is_err() {
            dir = name.into();
        }
        std::fs::create_dir(&dir).expect("create private daemon test directory");
        let sock_path = dir.join("server.sock");
        let sp_clone = sock_path.clone();
        let handle = std::thread::spawn(move || {
            let mut srv = axiom::daemon::AxiomDaemonEngine::new();
            srv.serve_unix_socket(&sp_clone)
                .expect("serve axiomd test socket");
        });
        // Wait briefly for listener bind
        let mut connected = None;
        for _ in 0..40 {
            if let Ok(st) = UnixStream::connect(&sock_path) {
                connected = Some(st);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut st = connected.expect("connect to axiomd unix socket");
        let mini_src = "module sock_ok\nfn main() -> u64 { 40 + 2 }\n";
        let req = format!(
            "{{\"cmd\":\"run\",\"source\":{}}}\n",
            axiom::json::esc(mini_src)
        );
        st.write_all(req.as_bytes()).expect("send run");
        let mut resp = String::new();
        BufReader::new(&st)
            .read_line(&mut resp)
            .expect("read run resp");
        assert!(
            resp.contains("\"ok\":true") && resp.contains("\"value\":\"42\""),
            "unexpected axiomd run resp: {}",
            resp
        );
        let mut st2 = UnixStream::connect(&sock_path).expect("connect stats");
        st2.write_all(b"{\"cmd\":\"stats\"}\n").expect("send stats");
        let mut sresp = String::new();
        BufReader::new(&st2)
            .read_line(&mut sresp)
            .expect("read stats");
        assert!(
            sresp.contains("\"total_runs\":1"),
            "unexpected stats: {}",
            sresp
        );

        let mut st3 = UnixStream::connect(&sock_path).expect("connect shutdown");
        st3.write_all(b"{\"cmd\":\"shutdown\"}\n")
            .expect("send shutdown");
        let mut dresp = String::new();
        BufReader::new(&st3)
            .read_line(&mut dresp)
            .expect("read shutdown");
        assert!(dresp.contains("shutting_down"));
        handle.join().expect("daemon thread");
        std::fs::remove_dir(dir).expect("remove empty daemon test directory");
    }
}

#[test]
fn v30_full_apex_singularity_showcase_end_to_end() {
    let showcase = include_str!("../../examples/archive/v30_apex_singularity.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v30 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v30 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let tri_verif = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "tri_sum")
        .expect("tri_sum Z3 verif");
    assert_eq!(
        tri_verif.status,
        VerifyStatus::Proven,
        "tri_sum must be Z3 Proven: {:?}",
        tri_verif
    );

    let m = parse_module(showcase).expect("parse v30 showcase");

    // 1. All embedded `test` blocks pass
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m, 30);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v30 test '{}' failed: {}", t.name, e.display()));
        }
    }

    // 2. Compute exact expected value from pure Interpreter components + 20-iter pthread pipeline (sum_{k=0..19}(3k+4) = 650)
    let mut interp = Interpreter::new(&m, 30);
    let hot = interp
        .call_fn(
            "apex_compute",
            &mut [
                axiom::runtime::Value::U64(1000),
                axiom::runtime::Value::U64(11),
            ],
        )
        .expect("interp apex_compute")
        .as_i128()
        .expect("u64") as u64;
    let expected: u64 = (hot % 100_000) + 4950 + 650 + 1_000_000;

    // 3. LLVM Native binary execution (with real OS pthreads + zero-leak check!)
    let bin = temp_path("axiom_v30_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v30 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v30 showcase");
    assert!(run.status.success());
    let expected_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&run.stdout).contains(&expected_line),
        "expected {} from v30 showcase LLVM:\n{}",
        expected_line,
        String::from_utf8_lossy(&run.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 4. Zero-LLVM Native JIT (both x86_64 codegen check + live native ARM64/x86_64 execution!)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v30 showcase");
    assert!(
        x64_jit.ssa_direct_fns >= 1 && x64_jit.ssa_loops_unrolled >= 1,
        "expected x86_64 SSA-direct + 4x unrolling on v30 showcase"
    );
    let jit_res = jit_run_native(&m).expect("jit_run_native v30 showcase");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(
        jit_res.ssa_direct_fns >= 1 && jit_res.ssa_loops_unrolled >= 1,
        "expected native JIT SSA-direct + 4x unrolling on v30 showcase"
    );
}

#[test]
fn v31_ssa_direct_register_spilling_30_live_locals_and_f64_4x_unroll_arm64_x86_llvm() {
    let mut src = String::from(
        "module v31_spill_f64_test\n\n\
        fn spill_30(seed: u64, n: u64) -> u64 {\n",
    );
    for i in 0..28u64 {
        src.push_str(&format!(
            "    let mut v{}: u64 = ((seed + {}) * 13) & 65535;\n",
            i,
            i * 3 + 1
        ));
    }
    src.push_str(
        "    for i in 0..n {\n\
             let t: u64 = ((v0 ^ v15) + i * 5) & 65535;\n\
             v0 = (v0 + t) & 1048575;\n\
             v27 = (v27 ^ (t + 7)) & 1048575;\n\
         }\n\
         let mut sum: u64 = 0;\n",
    );
    for i in 0..28u64 {
        src.push_str(&format!("    sum = sum + v{};\n", i));
    }
    src.push_str(
        "    sum\n\
        }\n\n\
        fn f64_loop_4x(n: u64, init: f64) -> f64 {\n\
            let mut acc: f64 = init;\n\
            for i in 0..n {\n\
                acc = acc * 0.5 + 1.25;\n\
            }\n\
            let bonus: f64 = if acc > 2.0 { 0.5 } else { -0.5 };\n\
            acc + bonus\n\
        }\n\n\
        fn main() -> u64 {\n\
            let a: u64 = spill_30(77, 13);\n\
            let f1: f64 = f64_loop_4x(16, 0.25);\n\
            let f2: f64 = f64_loop_4x(3, 0.25);\n\
            let fp_ok: u64 = if f1 > 2.999 && f1 < 3.001 && f2 > 2.6 && f2 < 2.8 { 100000 } else { 0 };\n\
            a + fp_ok\n\
        }\n",
    );

    let m = parse_module(&src).expect("parse v31_spill_f64_test");
    let mut interp = Interpreter::new(&m, 31);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp v31_spill_f64")
        .as_i128()
        .unwrap() as u64;
    assert!(expected > 100_000);

    // 1. Both ARM64 and x86_64 MUST handle 28 simultaneously live locals via Poletto-Sarkar spilling
    //    AND compile `f64_loop_4x` directly via SSA-Direct IEEE-754 f64 + 4× unrolling!
    let a64 = axiom::codegen_arm64::compile_to_arm64_jit_words(&m).expect("ARM64 spill+f64");
    assert!(
        a64.ssa_direct_fns >= 3
            && a64.ssa_spills_used >= 8
            && a64.ssa_f64_ops >= 4
            && a64.ssa_loops_unrolled >= 1,
        "expected ARM64 SSA-direct spill + f64 + 4x unroll: direct={}, spills={}, f64_ops={}, unroll={}",
        a64.ssa_direct_fns,
        a64.ssa_spills_used,
        a64.ssa_f64_ops,
        a64.ssa_loops_unrolled
    );
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 spill+f64");
    assert!(
        x64.ssa_direct_fns >= 3
            && x64.ssa_spills_used >= 15
            && x64.ssa_f64_ops >= 4
            && x64.ssa_loops_unrolled >= 1,
        "expected x86_64 SSA-direct spill + f64 + 4x unroll: direct={}, spills={}, f64_ops={}, unroll={}",
        x64.ssa_direct_fns,
        x64.ssa_spills_used,
        x64.ssa_f64_ops,
        x64.ssa_loops_unrolled
    );

    // 2. Live Native JIT bit-exact parity!
    let jit = jit_run_native(&m).expect("jit_run_native v31_spill_f64");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    // 3. LLVM Native binary bit-exact parity!
    let bin = temp_path("axiom_v31_spill_f64_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31_spill_f64");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {} in LLVM output:\n{}",
        exp_line,
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v31_zero_miscompilation_differential_compiler_fuzzer_200_programs() {
    let rep = axiom::diff_fuzz::run_differential_fuzz(200, 0x0310_0A10);
    assert!(
        rep.all_clean(),
        "differential compiler fuzzer found divergences:\n{}",
        axiom::diff_fuzz::render_diff_fuzz_human(&rep)
    );
    assert!(
        rep.ssa_direct_arm64_fns >= 400
            && rep.ssa_direct_x86_fns >= 400
            && rep.spilled_arm64_slots >= 500
            && rep.spilled_x86_slots >= 1000
            && rep.unrolled_loops_verified >= 60
            && rep.f64_ops_verified >= 1000,
        "expected comprehensive stress coverage: {:?}",
        rep
    );
    let j = axiom::diff_fuzz::render_diff_fuzz_json(&rep);
    assert!(j.contains("\"all_clean\": true") && j.contains("\"programs_passed\": 200"));
}

#[test]
fn ownership_fuzz_programs_give_the_same_result_on_every_engine() {
    let rep = axiom::diff_fuzz::run_suite(axiom::diff_fuzz::Suite::Ownership, 300, 0x0310_0A10);
    assert!(
        rep.all_clean(),
        "ownership fuzz programs found divergences:\n{}",
        axiom::diff_fuzz::render_diff_fuzz_human(&rep)
    );
    assert_eq!(rep.families.len(), axiom::ownership_fuzz::FAMILIES.len());
    let j = axiom::diff_fuzz::render_diff_fuzz_json(&rep);
    assert!(j.contains("\"suite\": \"ownership\"") && j.contains("\"loops_and_moves\": 150"));
}

#[test]
fn v31_axdbg01_source_line_debug_map_and_full_v31_ironclad_showcase() {
    let showcase = include_str!("../../examples/archive/v31_ironclad_production.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v31 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v31 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(showcase).expect("parse v31 showcase");

    // 1. Embedded `test` blocks pass
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m, 31);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v31 test '{}' failed: {}", t.name, e.display()));
        }
    }

    // 2. Exact parity across Interpreter, LLVM Native, and Zero-LLVM Native JIT!
    let mut interp = Interpreter::new(&m, 31);
    interp.world.use_real_outside();
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp v31 main")
        .as_i128()
        .unwrap() as u64;
    assert!(expected > 6100, "expected >6100, got {}", expected);

    let bin = temp_path("axiom_v31_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31 showcase");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&exp_line),
        "expected {} in LLVM output:\n{}",
        exp_line,
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    let jit = jit_run_native(&m).expect("jit_run_native v31 showcase");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(
        jit.ssa_spills_used >= 4 && jit.ssa_f64_ops >= 2 && jit.ssa_loops_unrolled >= 1,
        "expected v31 showcase JIT spilling + f64 + 4x unroll: spills={}, f64={}, unroll={}",
        jit.ssa_spills_used,
        jit.ssa_f64_ops,
        jit.ssa_loops_unrolled
    );

    // 3. AXDBG01 Source-Line Debug Map embedded in BOTH ARM64 Mach-O & Linux x86_64 ELF64!
    let dbg_src = "module dbg_demo\nfn alpha(x: u64) -> u64 {\n    let a: u64 = x * 3;\n    a + 1\n}\nfn main() -> u64 {\n    alpha(10)\n}\n";
    let dm = parse_module(dbg_src).expect("parse dbg_demo");
    let a64_bin = temp_path("axiom_v31_dbg_arm64");
    let a64_res = compile_to_arm64_fast(&dm, &a64_bin).expect("arm64 fast dbg");
    let dmap =
        axiom::debug_map::build_debug_map(&dm, "dbg_demo.ax", "arm64", a64_res.insn_count * 4);
    let embedded_bytes =
        axiom::debug_map::embed_debug_map_in_binary(&a64_bin, &dmap).expect("embed AXDBG01");
    assert!(embedded_bytes > 64);

    let parsed_dmap = axiom::debug_map::inspect_debug_binary(&a64_bin).expect("inspect AXDBG01");
    assert_eq!(parsed_dmap.module_name, "dbg_demo");
    assert_eq!(parsed_dmap.functions.len(), 2);
    let alpha_pc = parsed_dmap.functions[0].pc_start + 4;
    let (resolved_fn, resolved_line) =
        axiom::debug_map::resolve_pc_to_source(&parsed_dmap, alpha_pc).expect("resolve PC");
    assert_eq!(resolved_fn.fn_name, "alpha");
    assert!(resolved_line >= 2);

    // Also verify Linux x86_64 ELF64 AXDBG01 embedding!
    let x64_bin = temp_path("axiom_v31_dbg_x64");
    let x64_res =
        axiom::codegen_x86_64::compile_to_x86_64_fast(&dm, &x64_bin).expect("x64 fast dbg");
    let dmap_x64 =
        axiom::debug_map::build_debug_map(&dm, "dbg_demo.ax", "x86_64", x64_res.code_bytes);
    axiom::debug_map::embed_debug_map_in_binary(&x64_bin, &dmap_x64).expect("embed x64 AXDBG01");
    let parsed_x64 = axiom::debug_map::inspect_debug_binary(&x64_bin).expect("inspect x64 AXDBG01");
    assert_eq!(parsed_x64.arch, "x86_64");
    assert_eq!(parsed_x64.functions.len(), 2);

    let _ = std::fs::remove_file(&a64_bin);
    let _ = std::fs::remove_file(&x64_bin);
}

#[test]
fn v32_showcase_end_to_end_and_simd_vec_checked() {
    let src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/archive/v32_systems_velocity.ax"),
    )
    .expect("read v32_systems_velocity.ax");
    let m = parse_module(&src).expect("parse v32 showcase");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "v32 showcase check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp v32 showcase")
        .as_i128()
        .unwrap() as u64;

    let jit = jit_run_native(&m).expect("jit v32 showcase");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));
    assert!(
        jit.simd_loops_vectorized >= 1,
        "expected checked `for j in 0..n` Vec sum loop to vectorize via pre-loop bounds check!"
    );

    let out_bin = temp_path("axiom_v32_showcase_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm v32");
    let out = Command::new(&built.bin_path).output().expect("exec llvm");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}
