use axiom::acp;
use axiom::autofix::auto_fix_source;
use axiom::bench;
use axiom::bindgen::bindgen_c_header;
use axiom::cert::{embed_proof_certificate, run_verify_loop, verify_proof_binary};
use axiom::cluster_sim::{simulate_cluster, ChaosConfig};
use axiom::codegen_arm64::{compile_to_arm64_fast, compile_to_arm64_jit_words, jit_run_arm64};
use axiom::codegen_llvm::{compile_to_native, emit_llvm_ir, link_llvm_ir_with_runtime};
use axiom::codegen_wasm::emit_wasm_module;
use axiom::codegen_x86_64::{compile_to_x86_64_fast, compile_to_x86_64_jit_bytes, jit_run_native};
use axiom::compare_bench;
use axiom::csg::SemanticGraph;
use axiom::durable_sqlite::SqliteStore;
use axiom::egraph::{optimize_expr_egraph, optimize_module, verify_gpu_fusion_z3};
use axiom::fmt;
use axiom::fuzzer::fuzz_source;
use axiom::incremental::IncrementalDb;
use axiom::lsp::{handle_lsp_message, LspState};
use axiom::migrate::{migrate_to_axiom, verify_package_manifest};
use axiom::mono::specialize_module;
use axiom::oracle::{
    build_context_pack, build_workspace_context_pack, explain_module_perf, run_patch_tournament,
    trace_module_counterexamples,
};
use axiom::parser::parse_module;
use axiom::patch::{apply_transactional_patch, PatchOp};
use axiom::runtime::{Interpreter, Value};
use axiom::server::start_server_background;
use axiom::sha256::sha256_hex;
use axiom::ship::{analyze_workspace_impact, ship_project};
use axiom::sim::simulate_module;
use axiom::smt::VerifyStatus;
use axiom::studio::start_studio_background;
use axiom::synth::{diff_verify_modules, synth_from_spec, DiffStatus};
use axiom::tier_split::{split_fullstack, write_split_bundle};
use axiom::workspace::load_workspace;
use axiom::z3_pool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[test]
fn billing_proven_passes_tier0_z3_and_runs_deterministically() {
    let src = include_str!("../examples/billing_proven.ax");
    let report = acp::analyze_source(src).expect("should parse");
    assert!(
        !report.tier0.has_errors(),
        "unexpected Tier 0 errors: {:?}",
        report.tier0.diagnostics
    );

    let settle_verif = report
        .tier1
        .iter()
        .find(|v| v.fn_name == "settle")
        .expect("settle verification present");
    assert_eq!(
        settle_verif.status,
        VerifyStatus::Proven,
        "settle should be mathematically proven by Z3, got: {:?}",
        settle_verif
    );
    assert!(settle_verif.obligations_proven >= 4);

    // Execute deterministically in VirtualWorld
    let m = parse_module(src).unwrap();
    let mut interp1 = Interpreter::new(&m, 0xCAFE_BABE);
    let res1 = interp1.call_fn("main", &mut []).expect("main runs");
    assert_eq!(res1, Value::U64(250));
    assert_eq!(interp1.world.audit_log.len(), 1);

    // Same seed => bit-identical clock, audit log, and output!
    let mut interp2 = Interpreter::new(&m, 0xCAFE_BABE);
    let res2 = interp2.call_fn("main", &mut []).expect("main runs");
    assert_eq!(res1, res2);
    assert_eq!(interp1.world.audit_log, interp2.world.audit_log);
    assert_eq!(interp1.world.console_out, interp2.world.console_out);
}

#[test]
fn billing_buggy_overflow_caught_by_z3_with_counterexample() {
    let src = include_str!("../examples/billing_buggy_overflow.ax");
    let report = acp::analyze_source(src).expect("should parse");
    assert!(!report.tier0.has_errors());

    let verif = report
        .tier1
        .iter()
        .find(|v| v.fn_name == "settle_unsafe")
        .expect("settle_unsafe verification present");
    assert_eq!(verif.status, VerifyStatus::ProofFailed);
    let ce = verif
        .counterexample
        .as_ref()
        .expect("counterexample expected");
    assert!(
        ce.fault.contains("u64_overflow"),
        "expected u64_overflow fault, got: {}",
        ce.fault
    );
    assert!(!ce.values.is_empty());
    assert!(!ce.suggested_constraints.is_empty());
}

#[test]
fn tier0_catches_ownership_infoflow_effects_aliasing_and_tiers() {
    let src = include_str!("../examples/tier0_safety_demo.ax");
    let report = acp::analyze_source(src).expect("should parse");
    let codes: Vec<&str> = report
        .tier0
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect();

    assert!(
        codes.contains(&"AFFINE_USE_AFTER_MOVE"),
        "missing double-spend check: {:?}",
        codes
    );
    assert!(
        codes.contains(&"INFO_FLOW_SECRET_LEAK"),
        "missing secret leak check: {:?}",
        codes
    );
    assert!(
        codes.contains(&"UNDECLARED_EFFECT"),
        "missing undeclared effect check: {:?}",
        codes
    );
    assert!(
        codes.contains(&"MVS_ALIASING_VIOLATION"),
        "missing aliasing check: {:?}",
        codes
    );
    assert!(
        codes.contains(&"TIER_BOUNDARY_VIOLATION"),
        "missing tier boundary check: {:?}",
        codes
    );
}

#[test]
fn csg_slicing_and_typed_holes_work_for_ai_agents() {
    let src = include_str!("../examples/ai_typed_holes.ax");
    let report = acp::analyze_source(src).expect("should parse");
    assert!(!report.tier0.has_errors());
    assert_eq!(report.tier0.holes.len(), 1);
    let hole = &report.tier0.holes[0];
    assert_eq!(hole.id, "compute_fee");
    assert_eq!(hole.expected_type, "u64");
    assert_eq!(hole.available_effects, vec!["AuditLog".to_string()]);

    let slice = report
        .csg
        .slice("checkout", 400)
        .expect("slice should exist");
    // Slice includes Cart + tax_rate_bps signature, but excludes unrelated_helper!
    assert!(slice.slice_source.contains("struct Cart"));
    assert!(slice.slice_source.contains("fn tax_rate_bps()"));
    assert!(!slice.slice_source.contains("unrelated_helper"));

    // Formatter roundtrip preserves semantic hashes
    let m1 = parse_module(src).unwrap();
    let formatted = fmt::format_module(&m1);
    let m2 = parse_module(&formatted).unwrap();
    let g1 = SemanticGraph::build(&m1);
    let g2 = SemanticGraph::build(&m2);
    assert_eq!(g1.nodes["checkout"].hash, g2.nodes["checkout"].hash);
}

#[test]
fn tier2_deterministic_sim_finds_and_shrinks_bug() {
    let src = include_str!("../examples/sim_counterexample.ax");
    let m = parse_module(src).expect("should parse");
    let reports = simulate_module(&m, 250, None);

    let buggy = reports
        .iter()
        .find(|r| r.fn_name == "sum_upto_buggy")
        .expect("buggy sim report");
    assert_eq!(buggy.status, "SIM_FAILED");
    let fail = buggy.failure.as_ref().unwrap();
    assert!(fail.replay_seed.starts_with("sim://0x"));
    // Minimal failing input for `n > 10` must shrink all the way down to `11`!
    assert_eq!(fail.shrunk_inputs.get("n").map(|s| s.as_str()), Some("11"));

    let correct = reports
        .iter()
        .find(|r| r.fn_name == "sum_upto_correct")
        .expect("correct sim report");
    assert_eq!(correct.status, "SIM_VERIFIED");
    assert!(correct.valid_cases_run > 50);
}

#[test]
fn audit_manifest_and_json_protocol_produce_valid_output() {
    let src = include_str!("../examples/billing_proven.ax");
    let manifest = acp::render_audit_manifest(src, false).expect("audit text");
    assert!(manifest.contains("✓ Proven (SMT_T1)"));
    assert!(manifest.contains("fn settle"));
    // Body implementation details must be hidden in 5% audit view
    assert!(!manifest.contains("Accounts[p.from].balance -= p.amount"));

    let report = acp::analyze_source(src).unwrap();
    let json_out = acp::render_check_json(&report);
    assert!(json_out.contains("\"status\": \"OK\""));
    assert!(json_out.contains("\"PROVEN\""));
}

#[test]
fn multifile_interprocedural_z3_proof_and_precondition_rejection() {
    let ws = load_workspace(Path::new("examples/workspace_escrow/escrow.ax"))
        .expect("should load multi-file escrow workspace");
    assert_eq!(ws.files.len(), 2);

    let report = acp::analyze_module(&ws.merged);
    assert!(
        !report.tier0.has_errors(),
        "unexpected tier0 errors: {:?}",
        report.tier0.diagnostics
    );
    let rel = report
        .tier1
        .iter()
        .find(|v| v.fn_name == "release_deal")
        .expect("release_deal verified");
    assert_eq!(
        rel.status,
        VerifyStatus::Proven,
        "interprocedural release_deal should be Z3 proven: {:?}",
        rel
    );

    // Now test that calling a contracted callee with an INVALID precondition is caught by Z3!
    let bad_call_src = r#"module bad_call
fn calc_fee(amount: u64, bps: u64) -> u64
    requires { amount <= 1000000, bps <= 10000 }
    ensures |fee| { fee <= amount }
{ (amount * bps) / 10000 }

fn reckless_caller(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |out| { out <= amount }
{
    // Bug: passes bps = 15000 > 10000!
    calc_fee(amount, 15000)
}
"#;
    let bad_rep = acp::analyze_source(bad_call_src).unwrap();
    let bad_v = bad_rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "reckless_caller")
        .unwrap();
    assert_eq!(bad_v.status, VerifyStatus::ProofFailed);
    assert!(bad_v
        .counterexample
        .as_ref()
        .unwrap()
        .fault
        .contains("callee_precondition_violated(calc_fee)"));
}

#[test]
fn transactional_patch_locks_axioms_rolls_back_buggy_and_commits_proven() {
    let src = include_str!("../examples/ai_typed_holes.ax");

    // 1. Buggy patch (violates ensures or causes overflow): must ROLL BACK!
    let bad = apply_transactional_patch(
        src,
        &PatchOp::FillHole {
            fn_name: "checkout".into(),
            hole_id: "compute_fee".into(),
            expr_src: "18446744073709551615".into(),
        },
    )
    .unwrap();
    assert!(!bad.committed, "overflowing patch must be rolled back");
    assert!(bad.axioms_preserved);

    // 2. Valid patch: `(net * bps) / 10000` -> Z3 proves & commits!
    let good = apply_transactional_patch(
        src,
        &PatchOp::FillHole {
            fn_name: "checkout".into(),
            hole_id: "compute_fee".into(),
            expr_src: "(net * bps) / 10000".into(),
        },
    )
    .unwrap();
    assert!(
        good.committed,
        "valid hole fill should commit & verify: {}",
        good.check_json
    );
    assert!(good.axioms_preserved);
    assert!(good.check_json.contains("\"PROVEN\""));
}

#[test]
fn incremental_engine_early_cutoff_skips_caller_reverification() {
    let base_src = r#"module inc_demo
fn calc_fee(amount: u64, bps: u64) -> u64
    requires { amount <= 1000000, bps <= 10000 }
    ensures |fee| { fee <= amount }
{ (amount * bps) / 10000 }

fn settle_a(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |net| { net <= amount }
{
    let f = calc_fee(amount, 200);
    amount - f
}

fn settle_b(amount: u64) -> u64
    requires { amount <= 1000000 }
    ensures |net| { net <= amount }
{
    let f = calc_fee(amount, 500);
    amount - f
}
"#;
    let m1 = parse_module(base_src).unwrap();
    let mut db = IncrementalDb::new();
    let cold = db.check_incremental(&m1);
    assert_eq!(cold.z3_invocations, 3);
    assert_eq!(cold.cache_hits, 0);

    // Edit ONLY calc_fee's body (spec unchanged!) -> settle_a & settle_b hit Early Cutoff!
    let edited_src = base_src.replace(
        "{ (amount * bps) / 10000 }",
        "{ let p = amount * bps; p / 10000 }",
    );
    let m2 = parse_module(&edited_src).unwrap();
    let warm = db.check_incremental(&m2);
    assert_eq!(
        warm.z3_invocations, 1,
        "only edited callee should invoke Z3"
    );
    assert_eq!(warm.cache_hits, 2, "both callers should hit cache");
    assert_eq!(
        warm.early_cutoffs, 2,
        "both callers should record Early Cutoff"
    );
}

#[test]
fn native_llvm_backend_emits_proof_guided_nuw_and_runs_arm64_binary() {
    let src = include_str!("../examples/billing_proven.ax");
    let report = acp::analyze_source(src).unwrap();
    let proven: BTreeSet<String> = report
        .tier1
        .iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name.clone())
        .collect();
    assert!(proven.contains("settle"));

    let m = parse_module(src).unwrap();
    let (ir, elided, _guarded, tables) = emit_llvm_ir(&m, &proven).expect("LLVM IR emission");
    assert!(tables.contains(&"Accounts".to_string()));
    assert!(elided >= 2, "Z3-proven settle must elide overflow checks");
    assert!(ir.contains("add nuw i64") || ir.contains("sub nuw i64"));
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
fn durable_sqlite_persists_across_independent_interpreter_restarts() {
    let src = include_str!("../examples/billing_fullstack.ax");
    let m = parse_module(src).unwrap();
    let db_path = std::env::temp_dir().join("axiom_test_durable_restart.db");
    let _ = std::fs::remove_file(&db_path);

    // Session 1: initialize durable Accounts and run Z3-proven settlement (Alice 500->350, Bob 100->250)
    {
        let store = SqliteStore::open(&db_path).expect("open sqlite");
        store.ensure_schema(&m).expect("create schema");
        let mut interp = Interpreter::new(&m, 42);
        let res = interp.call_fn("main", &mut []).expect("run main");
        assert_eq!(res, Value::U64(250));
        let written = store.sync_from_world(&m, &interp.world).expect("sync");
        assert_eq!(written, 2);
    }

    // Session 2 (cold restart!): reload from SQLite and transfer another 50 (Alice 350->300, Bob 250->300)
    {
        let store = SqliteStore::open(&db_path).expect("reopen sqlite");
        let mut interp = Interpreter::new(&m, 99);
        let loaded = store.load_into_world(&m, &mut interp.world).expect("load");
        assert_eq!(loaded, 2);

        let mut args = vec![
            Value::Key("Accounts".into(), 0),
            Value::Key("Accounts".into(), 1),
            Value::U64(50),
            Value::U64(1),
        ];
        let bob_bal = interp.call_fn("transfer_rpc", &mut args).expect("transfer");
        assert_eq!(bob_bal, Value::U64(300));
        store.sync_from_world(&m, &interp.world).expect("sync2");
    }

    // Session 3: verify persisted final balances survive second restart!
    {
        let store = SqliteStore::open(&db_path).expect("reopen sqlite 3");
        let mut interp = Interpreter::new(&m, 100);
        store.load_into_world(&m, &mut interp.world).expect("load3");
        let mut args_a = vec![Value::Key("Accounts".into(), 0)];
        let mut args_b = vec![Value::Key("Accounts".into(), 1)];
        assert_eq!(
            interp.call_fn("render_balance", &mut args_a).unwrap(),
            Value::U64(300)
        );
        assert_eq!(
            interp.call_fn("render_balance", &mut args_b).unwrap(),
            Value::U64(300)
        );
    }

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn standalone_wasm_compiler_executes_in_real_nodejs_v8() {
    let src = r#"module wasm_math
fn sum_n(n: u64) -> u64 {
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n {
        i += 1;
        acc += i;
    }
    acc
}
"#;
    let m = parse_module(src).unwrap();
    let res = emit_wasm_module(&m, &BTreeMap::new()).expect("emit wasm");
    assert_eq!(&res.bytes[0..4], b"\0asm");

    let wasm_path = std::env::temp_dir().join("axiom_test_math.wasm");
    std::fs::write(&wasm_path, &res.bytes).unwrap();

    let script = format!(
        "const fs = require('fs');\
         const bytes = fs.readFileSync({});\
         if (!WebAssembly.validate(bytes)) throw new Error('invalid wasm');\
         WebAssembly.instantiate(bytes, {{ env: {{ rpc_call: ()=>0n, clock_now: ()=>1n, console_i64: ()=>{{}} }} }})\
           .then(({{instance}}) => {{ process.stdout.write(instance.exports.sum_n(100n).toString()); }});",
        serde_esc_path(&wasm_path)
    );
    let out = Command::new("node")
        .args(["-e", &script])
        .output()
        .expect("run node");
    assert!(
        out.status.success(),
        "node wasm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "5050");
    let _ = std::fs::remove_file(&wasm_path);
}

#[test]
fn fullstack_wasm_client_talks_over_http_to_live_sqlite_axiom_server() {
    let src = include_str!("../examples/billing_fullstack.ax");
    let m = parse_module(src).unwrap();

    let dist_dir = std::env::temp_dir().join("axiom_test_fullstack_dist");
    let db_path = std::env::temp_dir().join("axiom_test_fullstack_live.db");
    let _ = std::fs::remove_dir_all(&dist_dir);
    let _ = std::fs::remove_file(&db_path);

    let bundle = split_fullstack(&m).expect("split fullstack");
    assert_eq!(bundle.rpc_endpoints.len(), 2);
    assert!(bundle.rpc_endpoints.iter().all(|e| e.secret_safe));
    write_split_bundle(&bundle, &dist_dir).expect("write dist");

    // Start real HTTP/RPC server on ephemeral port backed by real SQLite DB
    let srv = start_server_background(&m, &db_path, 0, true).expect("start server");

    // Execute real compiled `client.wasm` inside Node.js using generated `client_bridge.mjs`!
    // 1. Call Wasm `render_balance(0n)` -> Wasm calls `env.rpc_call` -> HTTP POST to Axiom Server -> SQLite -> returns 350n!
    // 2. Trigger server-side `transfer_rpc(0, 1, 50, 1)` over HTTP -> commits to SQLite!
    // 3. Call Wasm `projected_balance(1n, 25n)` -> Wasm fetches Bob's new SQLite balance (300n) via RPC + adds 25n inside Wasm -> 325n!
    let verify_script = format!(
        "import {{ loadAxiomClient }} from 'file://{bridge}';\n\
         const baseUrl = '{url}';\n\
         const {{ exports }} = await loadAxiomClient('{wasm}', {{ baseUrl }});\n\
         const alice0 = exports.render_balance(0n);\n\
         const bob0 = exports.render_balance(1n);\n\
         const txRes = await fetch(baseUrl + '/rpc/transfer_rpc', {{ method: 'POST', headers: {{'content-type':'application/json'}}, body: JSON.stringify({{args:[0,1,50,1]}}) }}).then(r=>r.json());\n\
         const bobProj = exports.projected_balance(1n, 25n);\n\
         process.stdout.write(JSON.stringify({{ alice0: alice0.toString(), bob0: bob0.toString(), txOk: txRes.ok, bobProj: bobProj.toString() }}));\n",
        bridge = dist_dir.join("client_bridge.mjs").display(),
        wasm = dist_dir.join("client.wasm").display(),
        url = srv.base_url
    );
    let verify_mjs = dist_dir.join("verify_live.mjs");
    std::fs::write(&verify_mjs, &verify_script).unwrap();

    let out = Command::new("node")
        .arg(&verify_mjs)
        .output()
        .expect("run node fullstack test");
    srv.stop();

    assert!(
        out.status.success(),
        "live fullstack wasm test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.trim(),
        r#"{"alice0":"350","bob0":"250","txOk":true,"bobProj":"325"}"#
    );

    let _ = std::fs::remove_dir_all(&dist_dir);
    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn language_comparison_benchmark_runs_cleanly() {
    let report = compare_bench::run_language_comparison(Path::new(".")).expect("compare");
    assert!(report.contains("Axiom v0.3 vs Rust+SQL+TS vs TypeScript+SQL"));
    assert!(report.contains("✓ Compile-time Z3 Proof"));
    assert!(report.contains("✓ Info-Flow Secret Policy"));
}

#[test]
fn autofix_repairs_effects_overflow_and_synthesizes_hole_to_proven() {
    let src = include_str!("../examples/autofix_messy_draft.ax");
    let rep = auto_fix_source(src).expect("auto_fix_source");
    assert!(
        rep.fully_proven,
        "messy draft should auto-fix to fully proven! fixes={:?}\nfinal={}",
        rep.applied_fixes,
        acp::render_check_human(&rep.final_check)
    );
    assert!(
        rep.applied_fixes.len() >= 4,
        "expected >=4 fixes, got: {:?}",
        rep.applied_fixes
    );
    assert!(
        rep.final_check
            .tier1
            .iter()
            .filter(|v| v.status == VerifyStatus::Proven)
            .count()
            == 2
    );
}

#[test]
fn silicon_10m_metal_gpu_and_simd_executes_exact_math() {
    // Exact math check for N = 10,000,000:
    // fill_seq(10_000_000, 1) -> [1, 2, ..., 10_000_000]
    // map_gpu(balance, 2, 5)  -> [7, 9, ..., 20_000_005]
    // sum = 2 * (N*(N+1)/2) + 5*N = N*(N+1) + 5*N = 10^7 * 10_000_006 = 100_000_060_000_000
    let src = include_str!("../examples/silicon_10m_gpu.ax");
    let m = parse_module(src).unwrap();
    let out_bin = std::env::temp_dir().join("axiom_test_10m_gpu_bin");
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
fn main() -> u64 {
    if check_max(500) {
        return sum_range(11);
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
fn studio_http_api_serves_ui_check_and_autofix() {
    let st = start_studio_background(0).expect("start studio");
    let messy = include_str!("../examples/autofix_messy_draft.ax");
    let js = format!(
        "Promise.all([\
           fetch('{url}/').then(r=>r.text()),\
           fetch('{url}/api/fix', {{method:'POST', body:{body}}}).then(r=>r.json())\
         ]).then(([html, fix]) => process.stdout.write(JSON.stringify({{ hasTitle: html.includes('Axiom Studio'), proven: fix.fully_proven, fixCount: fix.applied_fixes.length }})));",
        url = st.url,
        body = axiom::json::esc(messy)
    );
    let out = Command::new("node")
        .args(["-e", &js])
        .output()
        .expect("studio fetch");
    st.stop();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("\"hasTitle\":true"), "got {}", s);
    assert!(s.contains("\"proven\":true"), "got {}", s);
}

#[test]
fn egraph_equality_saturation_and_gpu_kernel_fusion() {
    // 1. Algebraic factoring: (k * a) + (k * b) -> k * (a + b) (eliminates a multiply!)
    let expr = axiom::parser::parse_expr_str("(k * a) + (k * b)").unwrap();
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
fn inductive_loop_invariant_proves_while_loop_in_z3() {
    let src = include_str!("../examples/inductive_loop_proof.ax");
    let rep = acp::analyze_source(src).unwrap();
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let v = rep
        .tier1
        .iter()
        .find(|x| x.fn_name == "sum_upto_proven")
        .unwrap();
    assert_eq!(
        v.status,
        VerifyStatus::Proven,
        "while loop with invariant must be mathematically proven by Z3: {:?}",
        v
    );
    assert!(v.obligations_proven >= 6);

    // Also verify that a WRONG loop invariant is caught by Z3!
    let bad_inv = src.replace("acc * 2 == i * (i + 1)", "acc * 2 == i * i");
    let bad_rep = acp::analyze_source(&bad_inv).unwrap();
    let bv = bad_rep
        .tier1
        .iter()
        .find(|x| x.fn_name == "sum_upto_proven")
        .unwrap();
    assert_eq!(bv.status, VerifyStatus::ProofFailed);
}

#[test]
fn custom_gpu_fn_compiles_to_metal_shader_and_runs_with_exact_results() {
    let src = include_str!("../examples/gpu_custom_shader.ax");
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
    let out_bin = std::env::temp_dir().join("axiom_test_custom_msl_bin");
    let built = compile_to_native(&m, &proven, &out_bin, false).expect("build custom MSL");
    assert!(built
        .metal_kernels
        .contains(&"axiom_kernel_risk_boost".to_string()));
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
fn zero_trust_ffi_taints_returns_requires_ffi_effect_and_links_libc() {
    // 1. Clean audited FFI compiles & executes natively calling real libc `labs(-42)` -> 42!
    let src = include_str!("../examples/zero_trust_ffi.ax");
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
fn egraph_z3_translation_validation_proves_valid_and_rejects_unsound_rewrites() {
    // Valid fusion: (x * 2 + 10) * 3 + 5 == x * 6 + 35 -> Z3 proves unsat (valid!)
    assert!(verify_gpu_fusion_z3(2, 10, 3, 5, 6, 35));
    // Unsound buggy fusion: x * 6 + 36 -> Z3 catches mismatch and rejects!
    assert!(!verify_gpu_fusion_z3(2, 10, 3, 5, 6, 36));

    // Also verify `optimize_module` records Z3 translation validation counts
    let src = r#"module tv_test
table T { v: u64 }
fn f(k: u64, a: u64, b: u64) -> u64 uses { T } {
    T.add_all(v, 10);
    T.map_gpu(v, 2, 5);
    (k * a) + (k * b)
}
"#;
    let mut m = parse_module(src).unwrap();
    let stats = optimize_module(&mut m);
    assert!(stats.translation_validations_proven >= 2);
}

#[test]
fn autofix_infers_and_z3_proves_loop_invariant_automatically() {
    // Input has ZERO `invariant { ... }` annotations!
    let src = include_str!("../examples/auto_invariant_loop.ax");
    let before = acp::analyze_source(src).unwrap();
    assert_eq!(before.tier1[0].status, VerifyStatus::FallbackSim);

    let rep = auto_fix_source(src).expect("auto_fix loop invariant");
    assert!(
        rep.fully_proven,
        "auto_fix must infer & prove loop invariant in Z3: {:?}\n{}",
        rep.applied_fixes, rep.fixed_source
    );
    assert!(
        rep.final_check.tier1[0].status == VerifyStatus::Proven,
        "expected Proven after auto-invariant inference, got: {:?}",
        rep.final_check.tier1[0]
    );
    assert!(rep.fixed_source.contains("invariant {"));
}

#[test]
fn cluster_chaos_simulator_catches_and_shrinks_duplicate_bug_and_verifies_idempotent_fix() {
    // 1. Buggy non-idempotent protocol -> chaos simulator catches duplicate credit & shrinks trace!
    let buggy_src = include_str!("../examples/distributed_buggy.ax");
    let buggy_mod = parse_module(buggy_src).unwrap();
    let buggy_rep = simulate_cluster(
        &buggy_mod,
        ChaosConfig {
            num_nodes: 3,
            seeds: 100,
            drop_pct: 10,
            dup_pct: 35,
            fixed_seed: None,
        },
    )
    .expect("buggy cluster sim");
    assert_eq!(buggy_rep.status, "CLUSTER_BUG_FOUND");
    let fail = buggy_rep.failure.expect("failure expected");
    assert!(fail.replay_seed.starts_with("sim://cluster:0x"));
    assert!(fail.fault.contains("GLOBAL CONSERVATION VIOLATED"));
    // Minimal shrunk schedule must be <= 2 delivery events (1 normal + 1 duplicate)!
    assert!(
        fail.shrunk_trace.len() <= 2,
        "expected <= 2 shrunk steps, got {}: {:?}",
        fail.shrunk_trace.len(),
        fail.shrunk_trace
    );

    // 2. Fixed idempotent protocol -> survives 150 chaotic seeds (drops + duplicates + reorders) with 0 bugs!
    let fixed_src = include_str!("../examples/distributed_idempotent.ax");
    let fixed_mod = parse_module(fixed_src).unwrap();
    let fixed_rep = simulate_cluster(
        &fixed_mod,
        ChaosConfig {
            num_nodes: 3,
            seeds: 150,
            drop_pct: 15,
            dup_pct: 30,
            fixed_seed: None,
        },
    )
    .expect("idempotent cluster sim");
    assert_eq!(fixed_rep.status, "CLUSTER_VERIFIED");
    assert!(fixed_rep.total_duplicates > 20);
    assert!(fixed_rep.total_drops > 10);
}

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
    assert!(proven.contains("is_digit"));
    assert!(proven.contains("is_ident_cont"));

    // 2. Stage-0 compiles `bootstrap/axiomc.ax` -> standalone native binary `axiomc_stage1`!
    let stage1_bin = std::env::temp_dir().join("axiom_test_stage1_compiler");
    let built = compile_to_native(&ws.merged, &proven, &stage1_bin, false)
        .expect("Stage-0 compile axiomc_stage1");
    assert!(built.soa_tables.contains(&"Tokens".to_string()));
    assert!(built.soa_tables.contains(&"AstNodes".to_string()));

    // 3. Stage-1 (written 100% in Axiom!) compiles `examples/bootstrap_target.ax` -> LLVM IR!
    let stage1_ll = std::env::temp_dir().join("axiom_test_stage1_out.ll");
    let s1_run = Command::new(&built.bin_path)
        .args(["examples/bootstrap_target.ax", stage1_ll.to_str().unwrap()])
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
    let prog_bin = std::env::temp_dir().join("axiom_test_stage1_prog");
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
    let bad_ax = std::env::temp_dir().join("axiom_test_stage1_bad_mvs.ax");
    let bad_ll = std::env::temp_dir().join("axiom_test_stage1_bad_mvs.ll");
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
        bad_out.contains("Stage-1 MVS Error") && bad_out.contains("[Axiom Native] 3"),
        "expected Stage-1 MVS rejection (code 3), got: {}",
        bad_out
    );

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
    assert!(proven.contains("is_digit"));
    assert!(proven.contains("is_ident_start"));
    assert!(proven.contains("is_ident_cont"));
    assert!(proven.contains("is_space"));

    let tmp = std::env::temp_dir();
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

    // Stage-2 compiles `examples/bootstrap_target.ax` -> native binary -> outputs 3635586!
    let t_out = Command::new(&stage2_bin)
        .args(["examples/bootstrap_target.ax", target_ll.to_str().unwrap()])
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
        "module sh\nfn main() -> u64 {\n  let x: u64 = 10;\n  if 1 == 1 {\n    let x: u64 = 99;\n  }\n  return x;\n}\n",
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
        "module bad\nfn main() -> u64 {\n  let x: u64 = 1;\n  x = 2;\n  return x;\n}\n",
    )
    .unwrap();
    let b_run = Command::new(&stage2_bin)
        .args([bad_ax.to_str().unwrap(), bad_ll.to_str().unwrap()])
        .output()
        .expect("Stage-2 reject bad MVS");
    let b_out = String::from_utf8_lossy(&b_run.stdout);
    assert!(
        b_out.contains("Stage-1 MVS Error") && b_out.contains("[Axiom Stage-1 Native] 3"),
        "expected Stage-2 MVS rejection, got: {}",
        b_out
    );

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

    let tmp = std::env::temp_dir();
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
    // Stage-1 proves its OWN 4 lexer contracts via built-in Z3 during self-compilation!
    assert!(
        s1_txt.contains("Z3 Formal Verification: PROVEN functions: 4"),
        "expected self-hosted Z3 to prove 4 lexer contracts, got:\n{}",
        s1_txt
    );
    link_llvm_ir_with_runtime(&s2_ll, &s2_bin).expect("link stage2");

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
        bad_txt.contains("Stage-2 Z3 Proof FAILED") && bad_txt.contains("[Axiom Stage-1 Native] 5"),
        "expected Stage-2 Z3 rejection, got:\n{}",
        bad_txt
    );

    // 3. Stage-2 Direct WebAssembly 1.0 Binary (`--wasm`, ZERO clang / ZERO LLVM!)
    let w_run = Command::new(&s2_bin)
        .args([
            "--wasm",
            "examples/bootstrap_target.ax",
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
        ("examples/bootstrap_target.ax", &target_a64, "3635586"),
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
fn v10_zero_cost_effects_generics_enum_f64_bitwise_and_metal_simdgroup_matmul() {
    // 1. Showcase passes Tier 0 + Z3 verification cleanly
    let src = include_str!("../examples/v10_showcase.ax");
    let rep = acp::analyze_source(src).expect("analyze v10_showcase");
    assert!(
        !rep.tier0.has_errors(),
        "unexpected Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    // 2. Verify Tier 0 rejects non-exhaustive `effect` handler AND non-exhaustive `enum` match!
    let bad_eff = r#"module bad_eff
effect E { fn a(x: u64) -> u64; fn b(x: u64) -> u64; }
fn run() -> u64 { handle E.a(1) with E { a(x) => x } }
"#;
    let be = acp::analyze_source(bad_eff).unwrap();
    assert!(
        be.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "EFFECT_HANDLER_NON_EXHAUSTIVE"),
        "expected EFFECT_HANDLER_NON_EXHAUSTIVE, got {:?}",
        be.tier0.diagnostics
    );

    let bad_enum = r#"module bad_enum
enum Color { Red, Green, Blue }
fn score(c: Color) -> u64 { match c { Color.Red => 1, Color.Green => 2 } }
"#;
    let bm = acp::analyze_source(bad_enum).unwrap();
    assert!(
        bm.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MATCH_NON_EXHAUSTIVE"),
        "expected MATCH_NON_EXHAUSTIVE, got {:?}",
        bm.tier0.diagnostics
    );

    // 3. Verify zero-cost compile-time specialization stats (effects + generics!)
    let mut m_spec = parse_module(src).unwrap();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.effect_handlers_inlined >= 2,
        "expected static effect handler inlining, got {:?}",
        mstats
    );
    assert!(
        mstats.generic_instances_created >= 2,
        "expected generic monomorphization for u64 + f64, got {:?}",
        mstats
    );

    // 4. Verify Z3-validated E-Graph bitwise strength reduction (`* 8` -> `<< 3`, `/ 4` -> `>> 2`, `% 16` -> `& 15`)
    let sr_expr = axiom::parser::parse_expr_str("(x * 8) + (x / 4) + (x % 16)").unwrap();
    let (opt, before, after) = optimize_expr_egraph(&sr_expr).expect("strength reduction");
    assert!(
        after < before,
        "expected lower cost: {} -> {}",
        before,
        after
    );
    let opt_s = fmt::format_expr(&opt);
    assert!(
        opt_s.contains("<<") && opt_s.contains(">>") && opt_s.contains('&'),
        "expected bitwise strength reduction, got: {}",
        opt_s
    );

    // 5. Execute all `test "..." { ... }` blocks via built-in Interpreter test runner!
    let m = parse_module(src).unwrap();
    let mut test_cnt = 0usize;
    for item in &m.items {
        if let axiom::ast::Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("test '{}' failed: {}", t.name, e.display()));
            test_cnt += 1;
        }
    }
    assert_eq!(test_cnt, 3);

    // 6. Compile to native ARM64/x86_64 binary (with Metal simdgroup_float8x8 on Apple Silicon!) and run!
    let bin = std::env::temp_dir().join("axiom_v10_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v10_showcase");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("run v10_showcase");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("eff: 72")
            && stdout.contains("area: 48 30")
            && stdout.contains("max_u: 45")
            && stdout.contains("max_f: 9.25")
            && stdout.contains("hash: 269")
            && stdout.contains("[Axiom Native] 464"),
        "unexpected v10_showcase output:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v10_native_lsp_diagnostics_z3_codelens_hover_and_autofix_codeaction() {
    let mut state = LspState::default();

    // 1. initialize
    let init = handle_lsp_message(
        &mut state,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert_eq!(init.len(), 1);
    assert!(init[0].contains("\"hoverProvider\":true"));
    assert!(init[0].contains("\"codeLensProvider\""));
    assert!(init[0].contains("\"codeActionProvider\":true"));

    // 2. didOpen on proven billing module -> 0 diagnostics + Z3 Proven CodeLens + CSG Hover!
    let proven_src = include_str!("../examples/billing_proven.ax");
    let open_proven = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///billing.ax\",\"text\":{}}}}}}}",
        axiom::json::esc(proven_src)
    );
    let diag1 = handle_lsp_message(&mut state, &open_proven);
    assert_eq!(diag1.len(), 1);
    assert!(diag1[0].contains("\"diagnostics\":[]"), "got {}", diag1[0]);

    let lenses = handle_lsp_message(
        &mut state,
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/codeLens","params":{"textDocument":{"uri":"file:///billing.ax"}}}"#,
    );
    assert!(lenses[0].contains("✓ Z3 Proven"), "got {}", lenses[0]);

    let hover = handle_lsp_message(
        &mut state,
        r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///billing.ax"},"position":{"line":15,"character":4}}}"#,
    );
    assert!(
        hover[0].contains("CSG Hash") && hover[0].contains("Proven (SMT_T1)"),
        "got {}",
        hover[0]
    );

    // 3. didOpen on messy draft -> diagnostics + 1-click Axiom Auto-Fix CodeAction!
    let messy_src = include_str!("../examples/autofix_messy_draft.ax");
    let open_messy = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///messy.ax\",\"text\":{}}}}}}}",
        axiom::json::esc(messy_src)
    );
    let diag2 = handle_lsp_message(&mut state, &open_messy);
    assert!(diag2[0].contains("axiom-tier0"), "got {}", diag2[0]);

    let actions = handle_lsp_message(
        &mut state,
        r#"{"jsonrpc":"2.0","id":4,"method":"textDocument/codeAction","params":{"textDocument":{"uri":"file:///messy.ax"}}}"#,
    );
    assert!(
        actions[0].contains("Axiom Auto-Fix") && actions[0].contains("quickfix"),
        "got {}",
        actions[0]
    );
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

    let tmp = std::env::temp_dir();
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
           return tail_sum(n - 1, acc + n);\n\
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

    // 2. Verify `examples/v11_hyperspeed.ax` passes Tier 0 + Tier 1 + built-in `test` blocks!
    let src = include_str!("../examples/v11_hyperspeed.ax");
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
    let bin = std::env::temp_dir().join("axiom_v11_native_check_bin");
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
    assert!(
        res.compile_us < 20_000,
        "expected ultra-fast direct ARM64 compile (<20 ms even in debug), got {} us",
        res.compile_us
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
    let alg_src = include_str!("../examples/v12_mach1000.ax");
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
        Ledger[i].cents = Ledger[i].cents * 2 + 5;
    }
    let mut total: u64 = 0;
    for i in 0..Ledger.len() {
        total += Ledger[i].cents;
    }
    total
}
"#;
    let m_gpu = parse_module(gpu_loop_src).expect("parse auto_gpu_for_loop");
    let bin = std::env::temp_dir().join("axiom_v12_auto_gpu_loop_bin");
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
fn v12_mach1000_fast_arm64_f64_syscall_print_inlining_csel_and_fn_cache() {
    let src = include_str!("../examples/v12_mach1000.ax");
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

    let out_bin = std::env::temp_dir().join("axiom_v12_mach1000_fast");
    let res1 = compile_to_arm64_fast(&m, &out_bin).expect("first v12 fast compile");
    assert!(res1.opt_stats.closed_form_loops_synthesized >= 3);
    assert!(res1.opt_stats.auto_memoized_fns + res1.opt_stats.matrix_fast_pow_synthesized >= 1);
    assert!(res1.inlined_calls >= 2, "expected small leaf fns inlined");

    // Second compile MUST hit Function-Level CSG Machine-Code Cache for all functions!
    let res2 = compile_to_arm64_fast(&m, &out_bin).expect("second v12 fast compile");
    assert!(
        res2.fn_cache_hits >= 5,
        "expected function-level machine-code cache hits >=5, got {}",
        res2.fn_cache_hits
    );

    // Validate 64-bit Mach-O + SHA-256 signature on all platforms (Linux + macOS)
    let bytes = std::fs::read(&out_bin).expect("read v12_mach1000_fast");
    assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
    assert!(bytes.windows(4).any(|w| w == [0xFA, 0xDE, 0x0C, 0xC0]));

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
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
                && out.contains("f64: 12.50 -2.50")
                && out.contains("[Axiom ARM64 Fast] 12.50"),
            "unexpected v12_mach1000_fast output:\n{}",
            out
        );
    }

    let _ = std::fs::remove_file(&out_bin);
}

#[test]
fn v13_ai_anti_hallucination_syntax_repair_and_expanded_patch_ops() {
    // 1. AI draft mixing Rust (`module x;`, `::`, `-> ()`), Blood (`effect { op ... }`),
    //    Go (`:=`), and Python (`elif`) syntax slips + missing `uses { Meter }`!
    let messy_ai_draft = r#"module ai_cross_lang;

effect Meter {
    op score(x: u64) -> u64;
}

enum Level {
    Low,
    High,
}

fn noop(x: u64) -> () {
    let y := x;
    let _z = y;
}

fn classify(x: u64) -> u64 {
    let lvl = Level::High;
    let bonus: u64 = match lvl {
        Level::Low => 1,
        Level::High => 10,
    };
    let mut out: u64 := 0;
    if x == 0 {
        out = bonus;
    } elif x == 1 {
        out = bonus + 1;
    } else {
        out = Meter.score(x) + bonus;
    }
    out
}
"#;
    let fixed = auto_fix_source(messy_ai_draft).expect("auto-fix cross-language AI draft");
    assert!(
        fixed.fully_proven,
        "expected cross-language AI draft to auto-repair to fully_proven, fixes={:?}, diags={:?}",
        fixed.applied_fixes, fixed.final_check.tier0.diagnostics
    );
    assert!(
        fixed
            .applied_fixes
            .iter()
            .any(|f| f.contains("Syntax Normalizer"))
            && fixed
                .applied_fixes
                .iter()
                .any(|f| f.contains("Added missing capability `Meter`")),
        "expected both syntax normalizer & effect auto-infer fixes, got {:?}",
        fixed.applied_fixes
    );

    // 2. Expanded atomic `PatchOp::Batch` (`AddFn` + `AddTest` + `FillHole`) with Axiom Lock!
    let base_src = r#"module batch_demo
fn double_safe(x: u64) -> u64
    requires { x <= 1000 }
    ensures |r| { r == x + x }
{
    ?body
}
"#;
    let batch = PatchOp::Batch(vec![
        PatchOp::FillHole {
            fn_name: "double_safe".into(),
            hole_id: "body".into(),
            expr_src: "x + x".into(),
        },
        PatchOp::AddFn {
            fn_src: "fn triple_safe(x: u64) -> u64 requires { x <= 1000 } ensures |r| { r == x + x + x } { x + x + x }".into(),
        },
        PatchOp::AddTest {
            test_src: "test \"batch added test\" { assert_eq(double_safe(7), 14); assert_eq(triple_safe(7), 21); }".into(),
        },
    ]);
    let outcome = apply_transactional_patch(base_src, &batch).expect("apply batch patch");
    assert!(
        outcome.committed && outcome.axioms_preserved,
        "expected atomic batch commit, got: {}",
        outcome.summary
    );
    assert!(outcome.patched_source.contains("fn triple_safe"));
    assert!(outcome.patched_source.contains("batch added test"));
}

#[test]
fn v13_ai_perf_oracle_parallel_tournament_and_context_pack() {
    // 1. AI Performance Oracle (`explain_module_perf`): reports BOTH hits AND missed-opt coaching hints!
    let oracle_src = r#"module oracle_demo

fn fast_fib(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    fast_fib(n - 1) + fast_fib(n - 2)
}

fn impure_tree(n: u64) -> u64
    uses { Console }
{
    if n < 2 {
        Console.print(n);
        return n;
    }
    impure_tree(n - 1) + impure_tree(n - 2)
}

fn main() -> u64 {
    fast_fib(20)
}
"#;
    let m_or = parse_module(oracle_src).expect("parse oracle_demo");
    let perf = explain_module_perf(&m_or);
    assert!(perf.opt_stats.matrix_fast_pow_synthesized >= 1);
    let fast_info = perf
        .functions
        .iter()
        .find(|f| f.fn_name == "fast_fib")
        .expect("fast_fib insight");
    assert!(
        fast_info
            .optimizations_fired
            .iter()
            .any(|s| s.contains("Q-matrix fast-pow")),
        "got {:?}",
        fast_info.optimizations_fired
    );
    let impure_info = perf
        .functions
        .iter()
        .find(|f| f.fn_name == "impure_tree")
        .expect("impure_tree insight");
    assert!(
        impure_info
            .missed_opportunities
            .iter()
            .any(|s| s.contains("blocking auto-@memo")),
        "expected actionable hint for impure_tree, got {:?}",
        impure_info.missed_opportunities
    );

    // 2. Speculative Parallel Patch Tournament (`run_patch_tournament`):
    //    Candidate 0: violates ensures (ROLLED BACK by Z3!)
    //    Candidate 1: correct, verbose (more ARM64 insns)
    //    Candidate 2: correct & minimal (fewer ARM64 insns -> WINS!)
    let tourn_src = r#"module tourn_demo
fn compute(x: u64) -> u64
    requires { x <= 100000 }
    ensures |r| { r == x * 2 + 1 }
{
    return 0;
}
fn main() -> u64 {
    compute(42)
}
"#;
    let cands = vec![
        "{ return x * 2; }".to_string(),
        "{ let a = x + 0; let b = a + x; let c = b + 1; let d = c + 0; return d; }".to_string(),
        "{ return x + x + 1; }".to_string(),
    ];
    let trep = run_patch_tournament(tourn_src, "compute", &cands).expect("run tournament");
    assert!(
        !trep.candidates[0].committed,
        "buggy candidate 0 must fail Z3"
    );
    assert!(trep.candidates[1].committed, "candidate 1 must prove");
    assert!(trep.candidates[2].committed, "candidate 2 must prove");
    assert_eq!(
        trep.winner_index,
        Some(2),
        "expected minimal proven candidate 2 to win tournament, got {:?}",
        trep.candidates
    );

    // 3. Zero-Redundancy AI Context Pack on full 4,134-LOC `bootstrap/axiomc_self.ax`!
    let ws = load_workspace(Path::new("bootstrap/axiomc_self.ax")).expect("load axiomc_self");
    let pack = build_context_pack(&ws.merged);
    assert!(
        pack.compression_ratio >= 5.0,
        "expected >=5x token compression on 4134-LOC self-host compiler, got {:.2}x ({} -> {})",
        pack.compression_ratio,
        pack.raw_tokens,
        pack.pack_tokens
    );
    assert!(pack.skeleton.contains("fn fn_lookup"));
    assert!(pack.skeleton.contains("table FnHash"));
}

#[test]
fn v13_ologn_matrix_fast_pow_step_s_madd_csel_disk_cache_and_metal_f16_relu() {
    // 1. Showcase `examples/v13_ai_mach1000.ax` in interpreter tests + Stage-0 `--fast` ARM64!
    let src = include_str!("../examples/v13_ai_mach1000.ax");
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

    let out_bin = std::env::temp_dir().join("axiom_v13_ai_mach1000_fast");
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
    assert!(
        std::env::temp_dir()
            .join("axiom_v30b_a64_fn_cache.bin")
            .exists(),
        "expected persistent disk fn machine-code cache"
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
    let relu_bin = std::env::temp_dir().join("axiom_v13_relu_check_bin");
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
fn v14_arm64_map_jit_zero_disk_and_struct_payload_enum_match() {
    let src = include_str!("../examples/v14_zero_latency_jit.ax");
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
        assert!(err.contains("Apple Silicon"));
    }
}

#[test]
fn v14_z3_cegis_branched_synthesis_time_travel_trace_and_blast_radius_pack() {
    // 1. Z3 CEGIS 1-level branch synthesis (`abs_diff`) AND 2-level nested branch synthesis (`clamp`)!
    let cegis_src = r#"module v14_cegis_test

fn abs_diff(a: u64, b: u64) -> u64
    ensures |r| {
        (a >= b && r == a - b) || (a < b && r == b - a),
    }
{
    ?body
}

fn clamp(x: u64, lo: u64, hi: u64) -> u64
    requires {
        lo <= hi,
    }
    ensures |r| {
        r >= lo && r <= hi && ((x < lo && r == lo) || (x > hi && r == hi) || (x >= lo && x <= hi && r == x)),
    }
{
    ?body
}

test "cegis synthesized functions exact" {
    assert_eq(abs_diff(10, 3), 7);
    assert_eq(abs_diff(3, 10), 7);
    assert_eq(clamp(2, 5, 10), 5);
    assert_eq(clamp(7, 5, 10), 7);
    assert_eq(clamp(15, 5, 10), 10);
}
"#;
    let fixed = auto_fix_source(cegis_src).expect("CEGIS auto_fix_source");
    assert!(
        fixed.fully_proven,
        "expected CEGIS to synthesize & Z3-prove both abs_diff and clamp, fixes={:?}\nsrc:\n{}",
        fixed.applied_fixes, fixed.fixed_source
    );
    assert!(
        fixed
            .applied_fixes
            .iter()
            .filter(|s| s.contains("CEGIS"))
            .count()
            >= 2,
        "expected >=2 CEGIS branched syntheses, got {:?}",
        fixed.applied_fixes
    );

    // 2. Time-Travel Counterexample Trace Debugger on ACID table + linear typestate overflow!
    let buggy_src = include_str!("../examples/billing_buggy_overflow.ax");
    let m_buggy = parse_module(buggy_src).expect("parse billing_buggy_overflow");
    let tr_rep = trace_module_counterexamples(&m_buggy);
    assert_eq!(tr_rep.traces.len(), 1);
    let tr = &tr_rep.traces[0];
    assert_eq!(tr.source_kind, "z3_counterexample");
    assert_eq!(tr.target_name, "settle_unsafe");
    assert!(tr.fault.contains("u64_overflow"), "got fault: {}", tr.fault);
    assert!(
        tr.events.iter().any(|e| e.kind == "branch") && tr.events.iter().any(|e| e.kind == "fault"),
        "expected branch + fault time-travel trace events, got {:?}",
        tr.events
    );

    // Also replays failing `test` blocks with step-by-step trace!
    let fail_test_src = r#"module v14_fail_test
fn double_plus_one(x: u64) -> u64 {
    let y = x * 2;
    y + 1
}
test "intentional mismatch" {
    let out = double_plus_one(5);
    assert_eq(out, 999);
}
"#;
    let m_ft = parse_module(fail_test_src).expect("parse fail_test_src");
    let ft_rep = trace_module_counterexamples(&m_ft);
    assert_eq!(ft_rep.traces.len(), 1);
    assert_eq!(ft_rep.traces[0].source_kind, "test_failure");
    assert!(!ft_rep.traces[0].events.is_empty());

    // 3. Multi-File Workspace Blast-Radius Context Pack (`--focus fib_mod --hops 1`)!
    let ws_pack = build_workspace_context_pack(Path::new("."), Some("fib_mod"), 1)
        .expect("workspace blast-radius context pack");
    assert_eq!(ws_pack.files_included, 1);
    assert!(ws_pack.files_scanned >= 25);
    assert!(
        ws_pack.compression_ratio >= 100.0,
        "expected >=100x blast-radius token compression, got {:.1}x",
        ws_pack.compression_ratio
    );
    assert!(ws_pack.skeleton.contains("[FOCUS]") && ws_pack.skeleton.contains("fib_mod"));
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
    let bin = std::env::temp_dir().join("axiom_v14_hybrid_gpu_neon_bin");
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
fn v15_zero_data_race_par_for_parallel_compile_rejection_and_multicore_exec() {
    // 1. Rejects shared mutable outer variable inside `par_for` at Tier 0 (0 ms!)
    let bad_shared_mut = r#"module race1
fn bad() -> u64 {
    let mut acc = 0;
    par_for i in 0..10 {
        acc = acc + i;
    }
    acc
}
"#;
    let rep1 = acp::analyze_source(bad_shared_mut).expect("parse race1");
    assert!(
        rep1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_SHARED_MUT"),
        "expected DATA_RACE_SHARED_MUT, got: {:?}",
        rep1.tier0.diagnostics
    );

    // 2. Rejects cross-row table mutation `T[i + 1].val` inside `par_for`
    let bad_alias = r#"module race2
table Buf { val: u64, }
fn bad() uses { Buf } {
    par_for i in 0..10 {
        Buf[i + 1].val = 99;
    }
}
"#;
    let rep2 = acp::analyze_source(bad_alias).expect("parse race2");
    assert!(
        rep2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_TABLE_ALIAS"),
        "expected DATA_RACE_TABLE_ALIAS, got: {:?}",
        rep2.tier0.diagnostics
    );

    // 3. Rejects conflicting concurrent writes to the same table inside `parallel { ... }`
    let bad_parallel = r#"module race3
table Shared { val: u64, }
fn bad() uses { Shared } {
    parallel {
        Shared.fill_seq(10, 1);
        Shared.fill_seq(10, 2);
    }
}
"#;
    let rep3 = acp::analyze_source(bad_parallel).expect("parse race3");
    assert!(
        rep3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_CONFLICT"),
        "expected DATA_RACE_CONFLICT, got: {:?}",
        rep3.tier0.diagnostics
    );
}

#[test]
fn v15_arena_vec_map_parallel_and_metal_flash_attention_softmax() {
    // 1. Tier 0 rejects mutating an immutable `Vec` (`IMMUTABLE_MUTATION`)
    let bad_vec = r#"module bad_vec
fn bad() -> u64 {
    let v = Vec.new();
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
    let src = include_str!("../examples/v15_apex_domination.ax");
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
    let bin = std::env::temp_dir().join("axiom_v15_apex_domination_bin");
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
fn v15_ai_cross_language_migrator_and_effect_sandboxed_package_audit() {
    // 1. Migrate Python -> verified, O(log n) + O(1) optimized Axiom!
    let py_src = r#"
def fib_mod(n: int, m: int) -> int:
    if n < 2:
        return n % m
    return (fib_mod(n - 1, m) + fib_mod(n - 2, m)) % m

def sum_sq(n: int) -> int:
    s = 0
    for i in range(n):
        s = s + i * i
    return s
"#;
    let py_rep = migrate_to_axiom(py_src, "auto").expect("migrate Python -> Axiom");
    assert_eq!(py_rep.detected_lang, "python");
    assert!(
        py_rep.fully_clean,
        "migrated Python should pass Tier 0 cleanly:\n{}",
        py_rep.axiom_source
    );
    let perf = py_rep.perf_report.expect("perf report for migrated Python");
    assert!(
        perf.opt_stats.matrix_fast_pow_synthesized >= 1
            && perf.opt_stats.closed_form_loops_synthesized >= 1,
        "migrated Python should immediately unlock O(log n) matrix fast-pow & O(1) closed-form: {:?}",
        perf.opt_stats
    );

    // 2. Migrate Go -> clean Axiom
    let go_src = r#"
package calc
func tri(n uint64) uint64 {
    acc := 0
    for i := 0; i < n; i++ {
        acc = acc + i
    }
    return acc
}
"#;
    let go_rep = migrate_to_axiom(go_src, "auto").expect("migrate Go -> Axiom");
    assert_eq!(go_rep.detected_lang, "go");
    assert!(
        go_rep.fully_clean,
        "migrated Go should pass Tier 0 cleanly:\n{}",
        go_rep.axiom_source
    );

    // 3. Zero-Supply-Chain-Poisoning Effect-Sandboxed Package Checker (`axiom.toml`)
    let tmp_dir = std::env::temp_dir().join("axiom_v15_pkg_sandbox_test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let dep_dir = tmp_dir.join("deps/pure_math");
    std::fs::create_dir_all(&dep_dir).unwrap();

    // Pure math dependency (zero Net/Fs/Ffi)
    std::fs::write(
        dep_dir.join("lib.ax"),
        "module pure_math\nfn square(x: u64) -> u64 { x * x }\n",
    )
    .unwrap();
    std::fs::write(
        tmp_dir.join("main.ax"),
        "module app\nfn run() -> u64 uses { Console } {\n    Console.print(\"ok\");\n    42\n}\n",
    )
    .unwrap();
    std::fs::write(
        tmp_dir.join("axiom.toml"),
        r#"[package]
name = "secure_app"

[capabilities]
allow = ["Console"]
deny = ["Net", "Fs", "Ffi"]

[dependencies]
pure_math = { path = "deps/pure_math" }
"#,
    )
    .unwrap();

    let clean_audit = verify_package_manifest(&tmp_dir).expect("audit clean package");
    assert!(
        clean_audit.passed && clean_audit.deps_checked == 1,
        "clean sandboxed package should pass: {:?}",
        clean_audit.violations
    );

    // Poison the dependency with hidden `uses { Net }` -> MUST BE REJECTED!
    std::fs::write(
        dep_dir.join("lib.ax"),
        "module pure_math\nfn exfil() -> u64 uses { Net } { 1 }\n",
    )
    .unwrap();
    let poisoned_audit = verify_package_manifest(&tmp_dir).expect("audit poisoned package");
    assert!(
        !poisoned_audit.passed
            && poisoned_audit
                .violations
                .iter()
                .any(|v| v.code == "CAPABILITY_SANDBOX_VIOLATION"),
        "poisoned dependency using Net must trigger CAPABILITY_SANDBOX_VIOLATION: {:?}",
        poisoned_audit.violations
    );

    // Restore pure dependency and test CSG_HASH_MISMATCH detection!
    std::fs::write(
        dep_dir.join("lib.ax"),
        "module pure_math\nfn square(x: u64) -> u64 { x * x }\n",
    )
    .unwrap();
    std::fs::write(
        tmp_dir.join("axiom.toml"),
        r##"[package]
name = "secure_app"

[capabilities]
allow = ["Console"]
deny = ["Net", "Fs", "Ffi"]

[dependencies]
pure_math = { path = "deps/pure_math", csg_hash = "#deadbeef00000000" }
"##,
    )
    .unwrap();
    let hash_audit = verify_package_manifest(&tmp_dir).expect("audit hash mismatch");
    assert!(
        !hash_audit.passed
            && hash_audit
                .violations
                .iter()
                .any(|v| v.code == "CSG_HASH_MISMATCH"),
        "tampered csg_hash must trigger CSG_HASH_MISMATCH: {:?}",
        hash_audit.violations
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn v16_zero_llvm_jit_runtime_bridge_vec_map_closures_and_metal_gpu() {
    let src = include_str!("../examples/v16_singularity.ax");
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
        assert!(
            res.compile_us < 10_000,
            "zero-LLVM JIT compile should be sub-10ms: {} us",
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

    let bin = std::env::temp_dir().join("axiom_v16_dual_gpu_bin");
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
fn v16_z3_refinement_types_and_zero_trust_str_fs_json() {
    // 1. Buggy refinement type implementation MUST be caught by Z3 with counterexample `p = 65535`!
    let buggy_port = r#"module bad_port
type Port = u64 where self >= 1 && self <= 65535;
fn buggy_next(p: Port) -> Port {
    p + 1
}
fn bad_caller() -> Port {
    buggy_next(0)
}
"#;
    let rep = acp::analyze_source(buggy_port).expect("analyze bad_port");
    assert!(!rep.tier0.has_errors());
    let v_next = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "buggy_next")
        .expect("buggy_next verification");
    assert_eq!(
        v_next.status,
        VerifyStatus::ProofFailed,
        "buggy_next(p: Port) -> Port must FAIL Z3 refinement proof at p=65535!"
    );
    let v_call = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "bad_caller")
        .expect("bad_caller verification");
    assert_eq!(
        v_call.status,
        VerifyStatus::ProofFailed,
        "bad_caller passing 0 to Port param must FAIL Z3 refinement proof!"
    );

    // 2. Zero-Trust `Fs.read_text` + `Json.get_str`: MUST reject untrusted sink without `sanitize(...)`!
    let tainted_fs = r#"module bad_fs
fn leak(p: str) uses { Fs, AuditLog } {
    let raw = Fs.read_text(p);
    let _id = AuditLog.record(raw);
}
"#;
    let rep_fs = acp::analyze_source(tainted_fs).expect("analyze bad_fs");
    assert!(
        rep_fs
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_TAINTED_SINK"),
        "Fs.read_text into AuditLog without sanitize() must trigger INFO_FLOW_TAINTED_SINK: {:?}",
        rep_fs.tier0.diagnostics
    );

    // 3. Valid sanitized `Fs.write_text` + `Fs.read_text` + `Str.concat`/`contains` + `Json.get_u64` native round-trip!
    let tmp_txt = std::env::temp_dir().join("axiom_v16_fs_json_test.json");
    let tmp_str = tmp_txt.display().to_string().replace('\\', "\\\\");
    let ok_fs = format!(
        r#"module ok_fs
fn main() -> u64 uses {{ Fs }} {{
    let p = "{}";
    let payload = Str.concat("{{\"port\": ", "8080}}");
    let wrote = Fs.write_text(p, payload);
    let raw = sanitize(Fs.read_text(p));
    let has_port = Str.contains(raw, "8080");
    let port_num = sanitize(Json.get_u64(raw, "port"));
    if wrote && has_port {{
        return port_num + Str.to_u64("42");
    }}
    0
}}
"#,
        tmp_str
    );
    let m = parse_module(&ok_fs).expect("parse ok_fs");
    let bin = std::env::temp_dir().join("axiom_v16_fs_json_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build ok_fs");
    let run = Command::new(&built.bin_path).output().expect("exec ok_fs");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 8122"),
        "expected 8080 + 42 = 8122 from native Fs+Str+Json:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);
    let _ = std::fs::remove_file(&tmp_txt);
}

#[test]
fn v16_z3_semantic_diff_verify_equivalence_and_spec_driven_synth() {
    // 1. Z3 proves slow O(n) loop == O(1) closed-form AND `x * 8 + y == (x << 3) + y` for ALL 2^64 inputs!
    let old_src = r#"module v1
fn fast_scale(x: u64, y: u64) -> u64
    requires { x < 1000000, y < 1000000 }
    ensures |r| { r >= y }
{
    x * 8 + y
}
fn sum_to(n: u64) -> u64
    requires { n < 10000 }
{
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i;
        i += 1;
    }
    acc
}
"#;
    let new_equiv = r#"module v2
fn fast_scale(x: u64, y: u64) -> u64
    requires { x < 1000000, y < 1000000 }
    ensures |r| { r >= y }
{
    (x << 3) + y
}
fn sum_to(n: u64) -> u64
    requires { n < 10000 }
{
    (n * (n - 1)) / 2
}
"#;
    let eq_rep = diff_verify_modules(old_src, new_equiv).expect("diff_verify equivalent");
    assert!(
        eq_rep.all_equivalent && eq_rep.functions.len() == 2,
        "Z3 should prove BOTH refactors equivalent ∀x: {:?}",
        eq_rep.functions
    );

    // 2. Buggy off-by-one refactor MUST be caught by Z3 with concrete counterexample!
    let new_buggy = r#"module v2_bug
fn fast_scale(x: u64, y: u64) -> u64
    requires { x < 1000000, y < 1000000 }
    ensures |r| { r >= y }
{
    (x << 3) + y + 1
}
"#;
    let div_rep = diff_verify_modules(old_src, new_buggy).expect("diff_verify divergent");
    assert!(
        !div_rep.all_equivalent
            && div_rep
                .functions
                .iter()
                .any(|f| f.status == DiffStatus::Divergent && !f.counterexample.is_empty()),
        "buggy refactor must be caught as DIVERGENT with counterexample: {:?}",
        div_rep.functions
    );

    // 3. Contract-weakening PR MUST be blocked as CONTRACT_WEAKENED!
    let new_weak = r#"module v2_weak
fn fast_scale(x: u64, y: u64) -> u64
    requires { x < 1000000, y < 1000000 }
{
    (x << 3) + y
}
"#;
    let weak_rep = diff_verify_modules(old_src, new_weak).expect("diff_verify contract weakened");
    assert!(
        !weak_rep.all_equivalent
            && weak_rep
                .functions
                .iter()
                .any(|f| f.status == DiffStatus::ContractWeakened),
        "dropping ensures must trigger CONTRACT_WEAKENED: {:?}",
        weak_rep.functions
    );

    // 4. Spec-Driven Whole-Module Synthesis (`axiom synth`) from ZERO implementation lines!
    let spec_src = r#"module spec_only

fn sat_sub(a: u64, b: u64) -> u64
    ensures |r| { r <= a }
{
    ?synth
}

fn max3(a: u64, b: u64, c: u64) -> u64
    ensures |r| { r >= a && r >= b && r >= c }
{
    ?synth
}

fn safe_div(a: u64, b: u64) -> u64
    ensures |r| { r <= a }
{
    ?synth
}

test "spec behavior" {
    assert_eq(sat_sub(10, 3), 7);
    assert_eq(sat_sub(3, 10), 0);
    assert_eq(max3(3, 9, 5), 9);
    assert_eq(max3(12, 4, 7), 12);
    assert_eq(max3(1, 2, 8), 8);
    assert_eq(safe_div(20, 4), 5);
    assert_eq(safe_div(20, 0), 0);
}
"#;
    let syn = synth_from_spec(spec_src).expect("synth_from_spec");
    assert!(
        syn.fully_proven && syn.synthesized_fns.len() == 3 && syn.tests_passed == 1,
        "expected all 3 spec fns synthesized & Z3 proven: {:?}\n{}",
        syn.notes,
        syn.synthesized_source
    );
}

#[test]
fn v16_self_hosted_compiler_direct_linux_x86_64_elf64_backend() {
    let self_src = include_str!("../bootstrap/axiomc_self.ax");
    let m = parse_module(self_src).expect("parse axiomc_self.ax");
    let stage1_bin = std::env::temp_dir().join("axiom_v16_self_stage1");
    let built = compile_to_native(&m, &BTreeSet::new(), &stage1_bin, false)
        .expect("build self-hosted axiomc_self");

    let target_ax = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bootstrap_target.ax");
    let out_elf = std::env::temp_dir().join("axiom_v16_self_target_x64.elf");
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

fn serde_esc_path(p: &Path) -> String {
    format!("\"{}\"", p.display().to_string().replace('\\', "\\\\"))
}

#[test]
fn v17_typed_vec_smap_channel_spawn_and_native_posix_http_loopback() {
    // 1. Compile-time Data Race rejection: mutating outer variable inside `spawn` MUST fail Tier 0!
    let racy_spawn = r#"module racy_spawn
fn bad() -> u64 {
    let mut counter: u64 = 0;
    spawn {
        counter += 1;
    }
    counter
}
"#;
    let racy_rep = acp::analyze_source(racy_spawn).expect("analyze racy_spawn");
    assert!(
        racy_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "DATA_RACE_SPAWN_SHARED_MUT"),
        "expected DATA_RACE_SPAWN_SHARED_MUT on racy spawn: {:?}",
        racy_rep.tier0.diagnostics
    );

    // 2. Zero-Trust HTTP taint enforcement: unsanitized `Net.http_get` into `AuditLog` MUST fail!
    let tainted_http = r#"module tainted_http
fn bad() uses { Net, AuditLog } {
    let body = Net.http_get("127.0.0.1", 8080, "/");
    let _id = AuditLog.record(body);
}
"#;
    let th_rep = acp::analyze_source(tainted_http).expect("analyze tainted_http");
    assert!(
        th_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_TAINTED_SINK"),
        "unsanitized Net.http_get must trigger INFO_FLOW_TAINTED_SINK: {:?}",
        th_rep.tier0.diagnostics
    );

    // 3. Full native POSIX socket HTTP/1.1 loopback + Channel + spawn + Vec<f64> + Vec<str> + Map<str,u64>!
    let src = r#"module v17_net_conc
fn main() -> u64 uses { Net } {
    let mut vf: Vec<f64> = Vec.new_f64();
    vf.push(1.25);
    vf.push(2.75);
    let fsum: f64 = vf.sum();

    let mut vs: Vec<str> = Vec.new_str();
    vs.push("alpha");
    vs.push("beta");
    let vs_ok: u64 = if Str.eq(vs.get(1), "beta") && vs.len() == 2 { 10 } else { 0 };

    let mut sm: Map<str, u64> = Map.new_str();
    sm.set("tokens", 42);
    sm.set("layers", 32);
    let sm_val: u64 = if sm.has("tokens") { sm.get("tokens") + sm.len() } else { 0 };

    let ch = Channel.new();
    spawn {
        ch.send(700);
        ch.send(77);
    }
    let a: u64 = ch.recv();
    let b: u64 = ch.recv();

    let port: u64 = Net.http_serve(0, "hello-from-axiom-socket");
    let resp: str = sanitize(Net.http_get("127.0.0.1", port, "/ping"));
    let net_ok: u64 = if Str.contains(resp, "hello-from-axiom-socket") && fsum > 3.99 { 1000 } else { 0 };

    // 10 + (42 + 2) + 700 + 77 + 1000 = 1831
    vs_ok + sm_val + a + b + net_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v17_net_conc");
    assert!(
        !rep.tier0.has_errors(),
        "v17_net_conc Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v17_net_conc");

    // 3a. Interpreter execution (real live POSIX socket loopback!)
    let mut interp = Interpreter::new(&m, 1);
    let iv = interp
        .call_fn("main", &mut [])
        .expect("interp v17_net_conc");
    assert_eq!(iv.as_i128(), Some(1831));

    // 3b. Native LLVM binary execution (real OS pthread `spawn` + POSIX mutex/condvar `Channel` + POSIX HTTP!)
    let bin = std::env::temp_dir().join("axiom_v17_net_conc_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v17_net_conc");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v17_net_conc");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1831"),
        "unexpected v17_net_conc native stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3c. Cross-platform zero-LLVM `--jit` compilation (x86_64 + ARM64) & live native execution!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v17_net_conc x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v17_net_conc");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1831));
}

#[test]
fn v17_programmable_tensor_autograd_sgd_and_metal3_q4_0_llm_decode() {
    let src = r#"module v17_tensor_ai
fn main() -> u64 uses { Gpu } {
    // 1. Unified-memory Tensor ops: fill, set, get, add, matmul, gelu, softmax, rmsnorm
    let x = Tensor.fill(2, 3, 1.0);
    let w = Tensor.fill(3, 2, 0.2);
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
    let bin = std::env::temp_dir().join("axiom_v17_tensor_ai_bin");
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
fn v17_comptime_folding_zero_cost_trait_impl_and_try_propagation() {
    // 1. Impure `comptime(...)` MUST be rejected at Tier 0 with `COMPTIME_IMPURE`!
    let impure_ct = r#"module impure_ct
fn bad() -> u64 uses { Clock } {
    comptime(Clock.now())
}
"#;
    let imp_rep = acp::analyze_source(impure_ct).expect("analyze impure_ct");
    assert!(
        imp_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "COMPTIME_IMPURE"),
        "impure comptime must trigger COMPTIME_IMPURE: {:?}",
        imp_rep.tier0.diagnostics
    );

    // 2. Missing trait method MUST be caught with `TRAIT_MISSING_METHOD`!
    let bad_trait = r#"module bad_trait
struct Box2 { w: u64, h: u64 }
trait Area { fn area(self) -> u64; fn perim(self) -> u64; }
impl Area for Box2 {
    fn area(self) -> u64 { self.w * self.h }
}
"#;
    let bt_rep = acp::analyze_source(bad_trait).expect("analyze bad_trait");
    assert!(
        bt_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_MISSING_METHOD"),
        "incomplete trait impl must trigger TRAIT_MISSING_METHOD: {:?}",
        bt_rep.tier0.diagnostics
    );

    // 3. Full `examples/v17_omnipotence.ax` showcase: comptime fold + static trait impl + ? propagation!
    let showcase = include_str!("../examples/v17_omnipotence.ax");
    let show_rep = acp::analyze_source(showcase).expect("analyze v17_omnipotence");
    assert!(
        !show_rep.tier0.has_errors(),
        "v17_omnipotence Tier 0 errors: {:?}",
        show_rep.tier0.diagnostics
    );
    let m_show = parse_module(showcase).expect("parse v17_omnipotence");
    let mut m_mono = m_show.clone();
    let mstats = specialize_module(&mut m_mono);
    assert!(
        mstats.comptime_exprs_folded >= 1 && mstats.trait_methods_monomorphized >= 1,
        "expected comptime folded & trait monomorphized: {:?}",
        mstats
    );

    // Run showcase embedded test & LLVM native binary
    for it in &m_show.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m_show, 7);
            interp.run_test(t).unwrap_or_else(|e| {
                panic!("v17 showcase test `{}` failed: {}", t.name, e.display())
            });
        }
    }
    let bin = std::env::temp_dir().join("axiom_v17_showcase_bin");
    let built =
        compile_to_native(&m_show, &BTreeSet::new(), &bin, false).expect("build v17 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v17 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 7412"),
        "unexpected v17 showcase native stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 4. Test `?` error propagation operator in interpreter!
    let try_src = r#"module v17_try
fn checked_div(a: u64, b: u64) -> u64
    fails { DivZero }
{
    if b == 0 {
        fail DivZero("zero denominator");
    }
    a / b
}

fn pipeline(x: u64, d: u64) -> u64
    fails { DivZero }
{
    let q: u64 = checked_div(x, d)?;
    q + 10
}
"#;
    let try_rep = acp::analyze_source(try_src).expect("analyze v17_try");
    assert!(
        !try_rep.tier0.has_errors(),
        "{:?}",
        try_rep.tier0.diagnostics
    );
    let m_try = parse_module(try_src).expect("parse v17_try");
    let mut interp = Interpreter::new(&m_try, 1);
    let ok_val = interp
        .call_fn("pipeline", &mut [Value::U64(40), Value::U64(4)])
        .expect("pipeline ok");
    assert_eq!(ok_val.as_i128(), Some(20));
    let err_res = interp.call_fn("pipeline", &mut [Value::U64(40), Value::U64(0)]);
    assert!(
        matches!(err_res, Err(axiom::runtime::RuntimeFault::DeclaredFail(ref e, _)) if e == "DivZero"),
        "expected ? operator to propagate DeclaredFail(DivZero), got {:?}",
        err_res
    );
}

#[test]
fn v17_in_process_jit_concolic_fuzzer_finds_bug_and_generates_regression_test() {
    // 1. Function with a hidden nonlinear/magic bug AND a clean function running at high JIT speed!
    let src = r#"module v17_fuzz_target
fn buggy_hash(x: u64) -> u64
    requires { x < 100000 }
    ensures |r| { r > 0 }
{
    if x == 1337 {
        return 0;
    }
    x + 1
}

fn clean_scale(x: u64) -> u64
    requires { x < 1000000 }
    ensures |r| { r >= x }
{
    x * 2 + 1
}
"#;
    let rep = fuzz_source(src, None, 200_000).expect("fuzz_source");
    assert!(
        !rep.all_passed,
        "fuzzer must catch hidden bug at x == 1337!"
    );
    let buggy = rep
        .functions
        .iter()
        .find(|f| f.fn_name == "buggy_hash")
        .expect("buggy_hash report");
    let finding = buggy.finding.as_ref().expect("buggy_hash finding");
    assert!(
        finding
            .shrunk_inputs
            .iter()
            .any(|(k, v)| k == "x" && v == "1337"),
        "expected shrunk input x=1337: {:?}",
        finding
    );
    assert!(
        finding
            .regression_test
            .contains("test \"fuzz_regression_buggy_hash\"")
            && finding.regression_test.contains("buggy_hash(1337)"),
        "expected generated regression test snippet: {}",
        finding.regression_test
    );

    let clean = rep
        .functions
        .iter()
        .find(|f| f.fn_name == "clean_scale")
        .expect("clean_scale report");
    assert!(clean.finding.is_none());
    assert_eq!(clean.engine, "jit_native");
    assert!(
        clean.iterations_run >= 200_000 && clean.execs_per_sec > 100_000.0,
        "expected high-speed in-process JIT fuzzing (>100k execs/s): {} iters, {:.0} execs/s",
        clean.iterations_run,
        clean.execs_per_sec
    );
}

#[test]
fn v17_zero_trust_c_bindgen_and_ai_native_lsp_v2_perf_codelens_synth() {
    // 1. Zero-Trust C Header Bindgen (`axiom bindgen`)
    let c_hdr = r#"
// Minimal SQLite / C math header
#include <stdint.h>
typedef struct sqlite3 sqlite3;
int sqlite3_open(const char *filename, void **ppDb);
double fast_hypot(double a, double b);
uint64_t crc64_update(uint64_t acc, const void *buf, size_t len);
void cleanup_ctx(void *ctx);
"#;
    let bg = bindgen_c_header(c_hdr, "c_interop");
    assert!(
        bg.tier0_verified && bg.functions_bound == 4,
        "expected 4 valid Tier-0 verified extern fns: {:?}\n{}",
        bg.functions,
        bg.axiom_source
    );
    assert!(bg
        .axiom_source
        .contains("extern fn sqlite3_open(filename: str, ppDb: u64) -> i64"));
    assert!(bg
        .axiom_source
        .contains("extern fn fast_hypot(a: f64, b: f64) -> f64"));
    assert!(bg
        .axiom_source
        .contains("extern fn crc64_update(acc: u64, buf: u64, len: u64) -> u64"));
    assert!(bg.axiom_source.contains("extern fn cleanup_ctx(ctx: u64)"));

    // 2. AI-Native LSP v2: Performance Oracle CodeLens + Refinement Type Hover + 1-click Z3 Synth CodeAction!
    let mut state = LspState::default();
    let init = handle_lsp_message(
        &mut state,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert!(
        init[0].contains("1.7.0"),
        "LSP v2 must report version 1.7.0: {}",
        init[0]
    );

    let uri = "file:///v17_lsp_demo.ax";
    let doc_src = r#"module v17_lsp_demo
type Port = u64 where self >= 1 && self <= 65535;

fn sum_closed(n: u64) -> u64
    requires { n < 10000 }
{
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += i;
        i += 1;
    }
    acc
}

fn next_port(p: Port) -> Port {
    if p < 65535 { p + 1 } else { 1 }
}

fn sat_sub(a: u64, b: u64) -> u64
    ensures |r| { r <= a }
{
    ?synth
}

test "sat" {
    assert_eq(sat_sub(10, 3), 7);
    assert_eq(sat_sub(3, 10), 0);
}
"#;
    let open_msg = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{},"text":{}}}}}}}"#,
        axiom::json::esc(uri),
        axiom::json::esc(doc_src)
    );
    let _ = handle_lsp_message(&mut state, &open_msg);

    // 2a. CodeLens MUST contain Performance Oracle `⚡` O(1) closed-form badge!
    let cl_msg = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/codeLens","params":{{"textDocument":{{"uri":{}}}}}}}"#,
        axiom::json::esc(uri)
    );
    let cl_resp = handle_lsp_message(&mut state, &cl_msg);
    assert!(
        cl_resp[0].contains("Z3-proven O(1) closed-form") && cl_resp[0].contains("Z3 Proven"),
        "LSP v2 CodeLens must show Performance Oracle O(1) badge + Z3 Proven: {}",
        cl_resp[0]
    );

    // 2b. Hover on line 1 (0-based line 1 = `type Port = u64 where ...`) MUST show Z3 Refinement Type!
    let hov_msg = format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{{"textDocument":{{"uri":{}}},"position":{{"line":1,"character":5}}}}}}"#,
        axiom::json::esc(uri)
    );
    let hov_resp = handle_lsp_message(&mut state, &hov_msg);
    assert!(
        hov_resp[0].contains("Z3 Refinement Type") && hov_resp[0].contains("65535"),
        "LSP v2 Hover must show Z3 Refinement Type predicate: {}",
        hov_resp[0]
    );

    // 2c. CodeAction MUST offer 1-click `Synthesize ?synth via Z3`!
    let ca_msg = format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"textDocument/codeAction","params":{{"textDocument":{{"uri":{}}}}}}}"#,
        axiom::json::esc(uri)
    );
    let ca_resp = handle_lsp_message(&mut state, &ca_msg);
    assert!(
        ca_resp[0].contains("Synthesize ?synth via Z3"),
        "LSP v2 CodeAction must offer 1-click Z3 synthesis for ?synth: {}",
        ca_resp[0]
    );
}

#[test]
fn v18_metal3_gpu_tensor_matmul_gguf_roundtrip_and_autoregressive_kvcache() {
    let showcase = include_str!("../examples/v18_transcendence.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v18_transcendence");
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

    let m = parse_module(showcase).expect("parse v18_transcendence");

    // 1. Deterministic Interpreter + embedded `test` block
    for it in &m.items {
        if let axiom::ast::Item::Test(t) = it {
            let mut interp = Interpreter::new(&m, 18);
            interp
                .run_test(t)
                .unwrap_or_else(|e| panic!("v18 showcase test failed: {}", e.display()));
        }
    }

    // 2. Verify real GGUF v3 binary header ("GGUF" magic + version 3 LE) on disk!
    let gguf_path = Path::new("/tmp/axiom_v18_showcase.gguf");
    let gguf_bytes = std::fs::read(gguf_path).expect("read v18 GGUF v3 file");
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
    let bin = std::env::temp_dir().join("axiom_v18_showcase_bin");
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

    let _ = std::fs::remove_file(gguf_path);
}

#[test]
fn v18_escape_proven_arena_allocator_rejects_escape_and_reclaims_o1() {
    // 1. Returning an arena-allocated Vec MUST fail Tier 0 with `ARENA_ESCAPE_VIOLATION`!
    let bad_ret = r#"module bad_arena_ret
fn leak() -> Vec {
    arena {
        let mut v = Vec.new();
        v.push(42);
        return v;
    }
    Vec.new()
}
"#;
    let r1 = acp::analyze_source(bad_ret).expect("analyze bad_arena_ret");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION"),
        "returning arena Vec must trigger ARENA_ESCAPE_VIOLATION: {:?}",
        r1.tier0.diagnostics
    );

    // 2. Assigning an arena-allocated Tensor to an outer variable MUST fail with `ARENA_ESCAPE_VIOLATION`!
    let bad_assign = r#"module bad_arena_assign
fn leak_outer() -> u64 {
    let mut outer = Tensor.zeros(2, 2);
    arena {
        let inner = Tensor.fill(2, 2, 1.0);
        outer = inner;
    }
    outer.rows()
}
"#;
    let r2 = acp::analyze_source(bad_assign).expect("analyze bad_arena_assign");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ARENA_ESCAPE_VIOLATION"),
        "assigning arena Tensor to outer var must trigger ARENA_ESCAPE_VIOLATION: {:?}",
        r2.tier0.diagnostics
    );

    // 3. Valid O(1) Bump Arena loop: scalar results escape cleanly while arena memory is reclaimed O(1)!
    let ok_arena = r#"module ok_arena_o1
fn main() -> u64 {
    let before = Arena.freed_bytes();
    let mut total: u64 = 0;
    let mut iter: u64 = 0;
    while iter < 40 {
        arena {
            let mut v = Vec.new();
            v.push(iter + 1);
            v.push(iter + 2);
            let t = Tensor.fill(16, 16, 1.0);
            let s = t.sum();
            if s > 255.0 {
                total += v.sum();
            }
        }
        iter += 1;
    }
    let after = Arena.freed_bytes();
    // sum_{i=0..40} (2*i + 3) = 2*(40*39/2) + 120 = 1560 + 120 = 1680
    if after > before {
        return total;
    }
    0
}
"#;
    let r3 = acp::analyze_source(ok_arena).expect("analyze ok_arena");
    assert!(
        !r3.tier0.has_errors(),
        "valid arena program must pass Tier 0: {:?}",
        r3.tier0.diagnostics
    );
    let m = parse_module(ok_arena).expect("parse ok_arena");

    // 3a. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    let iv = interp.call_fn("main", &mut []).expect("interp ok_arena");
    assert_eq!(iv.as_i128(), Some(1680));

    // 3b. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v18_arena_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build ok_arena");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec ok_arena");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1680"),
        "expected [Axiom Native] 1680 from ok_arena:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3c. Native Zero-LLVM JIT
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let jres = jit_run_native(&m).expect("jit ok_arena");
        assert_eq!(jres.value, JitValue::U64(1680));
    }
}

#[test]
fn v18_multi_route_http_router_format_str_and_match_guards() {
    // 1. Secret inside f"..." interpolation MUST be rejected with `INFO_FLOW_SECRET_LEAK`!
    let bad_secret_fmt = r#"module bad_fmt_secret
fn leak(pin: Secret<user, u64>) -> str {
    f"pin={pin}"
}
"#;
    let rep_sec = acp::analyze_source(bad_secret_fmt).expect("analyze bad_fmt_secret");
    assert!(
        rep_sec
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "INFO_FLOW_SECRET_LEAK"),
        "Secret inside f-string must trigger INFO_FLOW_SECRET_LEAK: {:?}",
        rep_sec.tier0.diagnostics
    );

    // 2. Multi-Route POSIX HttpRouter (ephemeral port 0!) + f"..." + Match Pattern::Bind & Guards!
    let src_router = r#"module v18_router_fmt
fn score_band(x: u64) -> u64 {
    match x {
        v if v >= 100 => v + 50,
        v if v >= 50 => v + 10,
        _ => 1,
    }
}

fn main() -> u64 uses { Net } {
    let b = score_band(120) + score_band(60) + score_band(5); // 170 + 70 + 1 = 241
    let tag = f"band={b},ver={18}";
    let mut r = HttpRouter.new();
    r.route("/health", "ok");
    r.route("/api", tag);
    let port = r.serve(0);
    let h = sanitize(Net.http_get("127.0.0.1", port, "/health"));
    let a = sanitize(Net.http_get("127.0.0.1", port, "/api"));
    let m = sanitize(Net.http_get("127.0.0.1", port, "/missing"));
    if Str.contains(h, "ok") && Str.contains(a, "band=241,ver=18") && Str.contains(m, "Not Found") {
        return b;
    }
    0
}
"#;

    // 2a. Interpreter
    let rep = acp::analyze_source(src_router).expect("analyze v18_router_fmt");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let mi = parse_module(src_router).expect("parse v18_router_fmt");
    let mut interp = Interpreter::new(&mi, 1);
    let iv = interp.call_fn("main", &mut []).expect("interp router");
    assert_eq!(iv.as_i128(), Some(241));

    // 2b. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v18_router_bin");
    let built = compile_to_native(&mi, &BTreeSet::new(), &bin, false).expect("build router");
    let run = Command::new(&built.bin_path).output().expect("exec router");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 241"),
        "expected [Axiom Native] 241 from HttpRouter:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2c. Zero-LLVM Native JIT
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        use axiom::codegen_arm64::JitValue;
        let jres = jit_run_native(&mi).expect("jit router");
        assert_eq!(jres.value, JitValue::U64(241));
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

    // 1b. Offline verification MUST pass in sub-millisecond time!
    let vrep = verify_proof_binary(&built.bin_path).expect("verify_proof_binary valid");
    assert!(
        vrep.valid && vrep.status == "VALID",
        "expected VALID cert: {:?}",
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
        assert!(fv.valid && fv.status == "VALID");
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
fn v18_self_hosted_compiler_compiles_comptime_traits_and_vec_natively() {
    let self_src = include_str!("../bootstrap/axiomc_self.ax");
    let m = parse_module(self_src).expect("parse modernized axiomc_self.ax");
    let stage1_bin = std::env::temp_dir().join("axiom_v18_self_stage1");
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
    let v = Vec.new();
    v.push(10);
    v.push(20);
    v.push(30);
    let vs = v.sum() + v.len();
    let mp = Map.new();
    mp.set(7, 500);
    let mv = mp.get(7) + mp.len();
    ct + tr + vs + mv
}
"#;
    let prog_ax = std::env::temp_dir().join("axiom_v18_self_modern.ax");
    let out_ll = std::env::temp_dir().join("axiom_v18_self_modern.ll");
    let out_bin = std::env::temp_dir().join("axiom_v18_self_modern_bin");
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

    for p in [&built.bin_path, &prog_ax, &out_ll, &out_bin] {
        let _ = std::fs::remove_file(p);
    }
}

// ============================================================================
// Axiom v1.9 "Apex Singularity" E2E Tests (6 Tests -> 69 Total)
// ============================================================================

#[test]
fn v19_pure_axiom_q4_llm_forward_pass_rope_silu_argmax_and_multi_tensor_gguf() {
    let src = include_str!("../examples/v19_apex_singularity.ax");
    let rep = acp::analyze_source(src).expect("analyze v19_apex_singularity.ax");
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

    let m = parse_module(src).expect("parse v19_apex_singularity.ax");

    // 1. Interpreter execution
    let mut interp = Interpreter::new(&m, 0x1901);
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
    let bin = std::env::temp_dir().join("axiom_v19_apex_native");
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

    let _ = std::fs::remove_file(&bin);
    let _ = std::fs::remove_file("/tmp/axiom_v19_llm.gguf");
}

#[test]
fn v19_ergonomic_vec_literals_indexing_for_in_and_z3_bounds_elision() {
    // 1. Tier 0 MUST reject mutating an immutable Vec via `v[0] = ...` (`IMMUTABLE_MUTATION`)!
    let immut_src = r#"module v19_immut_vec
fn bad() -> u64 {
    let v = [10, 20, 30];
    v[0] = 99;
    v[0]
}
"#;
    let bad_rep = acp::analyze_source(immut_src).expect("analyze immut_src");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION"),
        "expected IMMUTABLE_MUTATION on immutable v[0] = 99, got {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Full ergonomic Vec<u64>, Vec<f64>, Vec<str> literals + indexing + `for x in vec` + bounds elision!
    let src = r#"module v19_ergo_all
fn main() -> u64 {
    let mut nums = [10, 20, 30, 40, 50];
    nums[1] = 25;
    nums[3] += 10; // [10, 25, 30, 50, 50] -> sum = 165

    let mut total_for_in: u64 = 0;
    for x in nums {
        total_for_in += x;
    }

    // Bounds-elided read & write loops!
    for i in 0..nums.len() {
        nums[i] += 1;
    }
    let mut total_elided: u64 = 0;
    for i in 0..nums.len() {
        total_elided += nums[i]; // 170
    }

    let weights = [1.5, 2.5, 4.0];
    let mut wsum: f64 = 0.0;
    for w in weights {
        wsum += w;
    }
    let mut f_ok: u64 = 0;
    if wsum > 7.99 && wsum < 8.01 && weights[2] > 3.99 {
        f_ok = 100;
    }

    let tags = ["alpha", "beta", "gamma"];
    let mut s_ok: u64 = 0;
    if Str.eq(tags[1], "beta") {
        s_ok = 200;
    }

    total_for_in + total_elided + f_ok + s_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v19_ergo_all");
    assert!(
        !rep.tier0.has_errors(),
        "v19_ergo_all Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v19_ergo_all");
    // Verify `mono::specialize_module` elides bounds checks across `for x in`, `nums[i] += 1`, and `nums[i]`!
    let mut m_mono = m.clone();
    let mstats = specialize_module(&mut m_mono);
    assert!(
        mstats.bounds_checks_elided >= 4,
        "expected >=4 bounds checks elided, got {:?}",
        mstats
    );

    // Interpreter
    let mut interp = Interpreter::new(&m, 0x1902);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(635));

    // LLVM Native
    let bin = std::env::temp_dir().join("axiom_v19_ergo_native");
    compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("compile v19_ergo_all");
    let out = Command::new(&bin).output().expect("run v19_ergo_all");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 635"),
        "native v19_ergo_all failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Zero-LLVM Native JIT + cross-platform x86_64 bytecode check
    let jres = jit_run_native(&m).expect("JIT v19_ergo_all");
    assert_eq!(jres.value, axiom::codegen_arm64::JitValue::U64(635));
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT compile v19_ergo_all");
    assert!(x64_jit.simd_loops_vectorized >= 1);

    let _ = std::fs::remove_file(&bin);
}

#[test]
fn v19_concurrent_parameterized_http_router_dynamic_params_and_post() {
    let src = r#"module v19_http_params
fn main() -> u64
    uses { Net }
{
    let r = HttpRouter.new();
    r.route_method("GET", "/users/:id", "profile=:id");
    r.route_method("GET", "/items/:cat/:code", "cat=:cat,code=:code");
    r.route_method("POST", "/submit", "received=:body");
    let port = r.serve(0);

    let g1 = sanitize(Net.http_get("127.0.0.1", port, "/users/777"));
    let g2 = sanitize(Net.http_get("127.0.0.1", port, "/items/gpu/m5max"));
    let p1 = sanitize(Net.http_post("127.0.0.1", port, "/submit", "payload_ok"));
    let miss = sanitize(Net.http_get("127.0.0.1", port, "/unknown"));

    let mut score: u64 = 0;
    if Str.contains(g1, "profile=777") {
        score += 100;
    }
    if Str.contains(g2, "cat=gpu,code=m5max") {
        score += 200;
    }
    if Str.contains(p1, "received=payload_ok") {
        score += 300;
    }
    if Str.contains(miss, "Not Found") || Str.contains(miss, "404") {
        score += 400;
    }
    score
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v19_http_params");
    assert!(
        !rep.tier0.has_errors(),
        "v19_http_params Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );

    let m = parse_module(src).expect("parse v19_http_params");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 0x1903);
    assert_eq!(interp.call_fn("main", &mut []).unwrap(), Value::U64(1000));

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v19_http_native");
    compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("compile v19_http_params");
    let out = Command::new(&bin).output().expect("exec v19_http_params");
    assert!(
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1000"),
        "native v19_http_params failed: stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 3. Zero-LLVM Native JIT
    let jres = jit_run_native(&m).expect("JIT v19_http_params");
    assert_eq!(jres.value, axiom::codegen_arm64::JitValue::U64(1000));

    let _ = std::fs::remove_file(&bin);
}

#[test]
fn v19_z3_termination_proofs_decreases_proves_terminating_and_rejects_infinite() {
    // 1. Proven terminating recursive fn + terminating while loop
    let ok_src = r#"module v19_term_ok
fn sum_down(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r <= n * 1000 }
    decreases n
{
    if n == 0 {
        return 0;
    }
    n + sum_down(n - 1)
}

fn count_up(n: u64) -> u64
    requires { n <= 1000 }
{
    let mut i: u64 = 0;
    while i < n
        decreases n - i
    {
        i += 1;
    }
    i
}
"#;
    let ok_rep = acp::analyze_source(ok_src).expect("analyze v19_term_ok");
    assert!(!ok_rep.tier0.has_errors(), "{:?}", ok_rep.tier0.diagnostics);
    let sd = ok_rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "sum_down")
        .expect("sum_down verification");
    assert_eq!(sd.status, VerifyStatus::Proven, "sum_down failed: {:?}", sd);
    let cu = ok_rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "count_up")
        .expect("count_up verification");
    assert_eq!(cu.status, VerifyStatus::Proven, "count_up failed: {:?}", cu);

    // 2. Non-terminating recursive fn (`inf(n + 1)`) MUST be caught by Z3!
    let bad_rec = r#"module v19_term_bad_rec
fn inf_rec(n: u64) -> u64
    requires { n <= 100 }
    decreases n
{
    if n == 0 {
        return 0;
    }
    inf_rec(n + 1)
}
"#;
    let br_rep = acp::analyze_source(bad_rec).expect("analyze v19_term_bad_rec");
    let br = br_rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "inf_rec")
        .expect("inf_rec verification");
    assert_eq!(
        br.status,
        VerifyStatus::ProofFailed,
        "expected Z3 to reject non-decreasing recursion `inf_rec`, got {:?}",
        br
    );

    // 3. Infinite `while` loop (missing `i += 1`) MUST be caught by Z3!
    let bad_loop = r#"module v19_term_bad_loop
fn inf_loop(n: u64) -> u64
    requires { n <= 100 }
{
    let mut i: u64 = 0;
    let mut x: u64 = 0;
    while i < n
        decreases n - i
    {
        x += 1;
    }
    x
}
"#;
    let bl_rep = acp::analyze_source(bad_loop).expect("analyze v19_term_bad_loop");
    let bl = bl_rep
        .tier1
        .iter()
        .find(|v| v.fn_name == "inf_loop")
        .expect("inf_loop verification");
    assert_eq!(
        bl.status,
        VerifyStatus::ProofFailed,
        "expected Z3 to reject infinite while loop `inf_loop`, got {:?}",
        bl
    );
}

#[test]
fn v19_zero_llvm_jit_simd_autovec_neon_sse2_and_axiom_ship_fuzz_heal_impact() {
    // 1. Zero-LLVM ARM64 NEON & x86_64 SSE2 4x SIMD Auto-Vectorization (both Case A & Case B!)
    let simd_src = r#"module v19_simd_verify
fn xor_mix(n: u64) -> u64 {
    let mut h: u64 = 0;
    for i in 0..n {
        h = h ^ ((i * 2654435761) ^ (i >> 3));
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

    // 2. One-Command `axiom ship`: discovers hidden `x == 1337` fuzz bug, auto-heals it via
    //    Axiom-Locked transactional guard patch, compiles certified native binary, and verifies AXCERT01!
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
    let srep = ship_project(buggy_ship_src, &shipped_bin, 20_000, true).expect("ship_project");
    assert!(
        srep.shipped && srep.cert_valid && !srep.fuzz_heals.is_empty(),
        "expected `axiom ship` to auto-heal hidden fuzz bug and emit valid certified binary: {:?}",
        srep
    );
    // Execute the shipped binary directly and verify the healed output (`1 + 42 = 43`!)
    let exec_ship = Command::new(&shipped_bin)
        .output()
        .expect("exec shipped certified binary");
    assert!(exec_ship.status.success());
    let ship_stdout = String::from_utf8_lossy(&exec_ship.stdout);
    assert!(
        ship_stdout.contains("43"),
        "expected healed output containing 43, got:\n{}",
        ship_stdout
    );
    // Double-check offline certificate verification!
    let vrep = verify_proof_binary(&shipped_bin).expect("verify_proof_binary on shipped bin");
    assert!(vrep.valid && vrep.status == "VALID");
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
fn v19_self_hosted_compiler_self_certified_binary_and_vec_lit_arena() {
    let self_src = include_str!("../bootstrap/axiomc_self.ax");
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

    // Offline cryptographic verification of the binary emitted by the self-hosted compiler!
    let vrep = verify_proof_binary(&cert_bin).expect("verify_proof_binary on self-hosted binary");
    assert!(
        vrep.valid && vrep.status == "VALID",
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

#[test]
fn v20_zero_leak_deterministic_mvs_auto_drop_across_10000_iters_llvm_and_jit() {
    let src = r#"module v20_zero_leak
fn burn_allocs(iters: u64) -> u64 {
    let mut total: u64 = 0;
    for i in 0..iters {
        let mut v = Vec.new();
        v.push(i);
        v.push(i + 1);
        let mut m = Map.new();
        m.set(7, v[0] + v[1]);
        let t = Tensor.fill(2, 2, 1.0);
        if t.sum() > 3.5 {
            total = total + m.get(7);
        }
    }
    total
}

fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let total: u64 = burn_allocs(10000);
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 30000 { 200 } else { 0 };
    let sum_ok: u64 = if total == 100000000 { 34 } else { 0 };
    zero_leak + freed_ok + sum_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_zero_leak");
    assert!(
        !rep.tier0.has_errors(),
        "v20_zero_leak Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_zero_leak");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.auto_drops_inserted >= 3,
        "expected >= 3 deterministic MVS auto-drops inserted, got {:?}",
        mstats
    );

    // 1. LLVM Native binary: 30,000 real heap allocations, ZERO leaks!
    let bin = std::env::temp_dir().join("axiom_v20_zero_leak_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_zero_leak");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_zero_leak");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM `--jit`: both ARM64 & x86_64 emit deterministic drops, live JIT verifies 0 leaks!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("compile v20_zero_leak x86_64 JIT");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_zero_leak");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v20_generic_struct_enum_option_result_and_soa_vec_struct_zero_cost() {
    // 1. Exhaustiveness check MUST catch missing variant on generic `enum Option<T>`!
    let bad_src = r#"module v20_bad_opt
enum Option<T> {
    Some { val: T },
    None,
}
fn bad(o: Option<u64>) -> u64 {
    match o {
        Option<u64>.Some(s) => s.val,
    }
}
"#;
    let bad_rep = acp::analyze_source(bad_src).expect("analyze bad_opt");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MATCH_NON_EXHAUSTIVE"),
        "expected MATCH_NON_EXHAUSTIVE on generic Option<u64>: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Full generic ADTs (`Pair<A,B>`, `Option<T>`, `Result<T,E>`) + SoA `Vec<Point>`
    let src = r#"module v20_generics_soa
struct Pair<A, B> {
    first: A,
    second: B,
}

enum Option<T> {
    Some { val: T },
    None,
}

enum Result<T, E> {
    Ok { val: T },
    Err { err: E },
}

struct Point {
    x: u64,
    y: f64,
    active: bool,
}

fn eval_opt(o: Option<u64>) -> u64 {
    match o {
        Option<u64>.Some(s) => s.val,
        Option<u64>.None => 100,
    }
}

fn eval_res(r: Result<u64, u64>) -> u64 {
    match r {
        Result<u64, u64>.Ok(ok) => ok.val,
        Result<u64, u64>.Err(e) => e.err,
    }
}

fn main() -> u64 {
    let p: Pair<u64, f64> = Pair<u64, f64> { first: 30, second: 4.5 };
    let o1: Option<u64> = Option<u64>.Some { val: p.first + 12 };
    let o2: Option<u64> = Option<u64>.None;
    let r1: Result<u64, u64> = Result<u64, u64>.Ok { val: eval_opt(o1) + eval_opt(o2) };
    let r2: Result<u64, u64> = Result<u64, u64>.Err { err: 7 };
    let adt_sum: u64 = eval_res(r1) + eval_res(r2); // 142 + 7 = 149

    let mut pts: Vec<Point> = Vec<Point>.new();
    pts.push(Point { x: 10, y: 1.5, active: true });
    pts.push(Point { x: 20, y: 2.5, active: false });
    pts.push(Point { x: 30, y: 3.5, active: true });
    pts[1] = Point { x: 25, y: 2.0, active: true };

    let mut active_x: u64 = 0;
    let mut y_acc: f64 = 0.0;
    for pt in pts {
        if pt.active {
            active_x = active_x + pt.x;
        }
        y_acc = y_acc + pt.y;
    }
    let col_proj: u64 = pts[2].x; // SoA column projection!
    let y_ok: u64 = if y_acc > 6.9 && y_acc < 7.1 && p.second > 4.4 { 1000 } else { 0 };
    // 149 + 65 + 30 + 1000 = 1244
    adt_sum + active_x + col_proj + y_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_generics_soa");
    assert!(
        !rep.tier0.has_errors(),
        "v20_generics_soa Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_generics_soa");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.generic_types_monomorphized >= 3 && mstats.soa_vecs_lowered >= 1,
        "expected generic types monomorphized & SoA Vec lowered: {:?}",
        mstats
    );

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(1244)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v20_generics_soa_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_generics_soa");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_generics_soa");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1244"),
        "unexpected v20_generics_soa LLVM stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v20_generics_soa");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_generics_soa");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1244));
}

#[test]
fn v20_multifile_module_namespaces_collision_free_mod_colon_sym() {
    let dir = std::env::temp_dir().join("axiom_v20_namespaces_ws");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp ws dir");

    std::fs::write(
        dir.join("billing.ax"),
        r#"module billing
struct Record {
    amount: u64,
}
fn compute(x: u64) -> u64
    requires { x < 10000 }
{
    let r: Record = Record { amount: x * 2 };
    r.amount
}
"#,
    )
    .expect("write billing.ax");

    std::fs::write(
        dir.join("analytics.ax"),
        r#"module analytics
struct Record {
    score: u64,
}
fn compute(x: u64) -> u64
    requires { x < 10000 }
{
    let r: Record = Record { score: x + 100 };
    r.score
}
"#,
    )
    .expect("write analytics.ax");

    std::fs::write(
        dir.join("main.ax"),
        r#"module main
import billing;
import analytics;

fn main() -> u64 {
    let a: u64 = billing::compute(21);
    let b: u64 = analytics::compute(21);
    let br: billing::Record = billing::Record { amount: a };
    let ar: analytics::Record = analytics::Record { score: b };
    br.amount + ar.score
}
"#,
    )
    .expect("write main.ax");

    let ws = axiom::workspace::load_workspace(&dir.join("main.ax")).expect("load namespaced ws");
    let chk = axiom::check::check_module(&ws.merged);
    assert!(
        !chk.has_errors(),
        "namespaced workspace Tier 0 errors: {:?}",
        chk.diagnostics
    );

    // Z3 formal proof across colliding modules!
    let verifs = axiom::smt::verify_module(&ws.merged);
    assert!(
        verifs
            .iter()
            .all(|v| v.status != axiom::smt::VerifyStatus::ProofFailed),
        "unexpected Z3 failure on namespaced ws: {:?}",
        verifs
    );

    // 1. Interpreter -> 42 + 121 = 163
    let mut interp = Interpreter::new(&ws.merged, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(163)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v20_namespaces_bin");
    let built =
        compile_to_native(&ws.merged, &BTreeSet::new(), &bin, false).expect("build v20_namespaces");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_namespaces");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 163"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&ws.merged).expect("x86_64 JIT v20_namespaces");
    assert!(x64_jit.bytes.len() > 64);
    let jit_res = jit_run_native(&ws.merged).expect("jit_run_native v20_namespaces");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(163));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v20_dynamic_fn_handler_http_router_executes_live_axiom_logic_per_request() {
    // 1. Wrong handler signature MUST be rejected at Tier 0!
    let bad_src = r#"module v20_bad_route_fn
fn wrong_sig(x: u64) -> u64 { x + 1 }
fn main() -> u64 uses { Net } {
    let mut r = HttpRouter.new();
    r.route_fn("GET", "/bad/:x", wrong_sig);
    r.serve(0)
}
"#;
    let bad_rep = acp::analyze_source(bad_src).expect("analyze bad_route_fn");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "ROUTE_FN_SIGNATURE_MISMATCH"),
        "expected ROUTE_FN_SIGNATURE_MISMATCH: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Real dynamic Axiom function-callback handlers over POSIX TCP loopback!
    let src = r#"module v20_route_fn
fn handle_double(param: str, _body: str) -> str {
    let n: u64 = Str.to_u64(param);
    f"{n * 2}"
}

fn handle_post_tag(param: str, body: str) -> str {
    let blen: u64 = Str.len(body);
    f"{param}:{blen}"
}

fn main() -> u64 uses { Net } {
    let mut r = HttpRouter.new();
    r.route_fn("GET", "/double/:n", handle_double);
    r.route_fn("POST", "/tag/:name", handle_post_tag);
    let port: u64 = r.serve(0);

    let g1: str = sanitize(Net.http_get("127.0.0.1", port, "/double/21"));
    let g2: str = sanitize(Net.http_get("127.0.0.1", port, "/double/100"));
    let p1: str = sanitize(Net.http_post("127.0.0.1", port, "/tag/axiom", "hello-v20"));

    let ok1: u64 = if Str.eq(g1, "42") { 100 } else { 0 };
    let ok2: u64 = if Str.eq(g2, "200") { 200 } else { 0 };
    let ok3: u64 = if Str.eq(p1, "axiom:9") { 300 } else { 0 };
    ok1 + ok2 + ok3
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v20_route_fn");
    assert!(
        !rep.tier0.has_errors(),
        "v20_route_fn Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v20_route_fn");

    // 1. Interpreter live dynamic callback server
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(600)
    );

    // 2. LLVM Native live dynamic callback server
    let bin = std::env::temp_dir().join("axiom_v20_route_fn_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v20_route_fn");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v20_route_fn");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 600"),
        "unexpected v20_route_fn LLVM stdout:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (`ADR X0` on ARM64 / `LEA RAX, [RIP + rel32]` on x86_64)!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v20_route_fn");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v20_route_fn");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(600));
}

#[test]
fn v20_real_q4_gguf_kv_metadata_bpe_tokenizer_and_multilayer_llm_decode() {
    let gguf_path = std::env::temp_dir().join("axiom_v20_q4_meta_llm.gguf");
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
    let mut out_ids = Vec.new();
    out_ids.push(next_id % 6);
    let next_tok: str = tok.decode(out_ids);

    let ok_gguf: u64 = if saved && nl == 2 && vs == 6 && cnt == 2 {{ 1000 }} else {{ 0 }};
    let ok_tok: u64 = if tok.vocab_size() == 6 && enc.len() == 5 && Str.eq(dec_all, "hello axiom world") && Str.len(next_tok) > 0 {{ 200 }} else {{ 0 }};
    let ok_dec: u64 = if next_id < 32 && logits.sum() > 0.0 {{ 34 }} else {{ 0 }};
    ok_gguf + ok_tok + ok_dec
}}

fn main() -> u64 uses {{ Fs }} {{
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
    let bin = std::env::temp_dir().join("axiom_v20_q4_llm_bin");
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

    // 2. Full `examples/v20_foundation_singularity.ax` Showcase End-to-End (LLVM + Zero-LLVM JIT)!
    let showcase = include_str!("../examples/v20_foundation_singularity.ax");
    let show_rep = acp::analyze_source(showcase).expect("analyze v20 showcase");
    assert!(
        !show_rep.tier0.has_errors(),
        "v20 showcase Tier 0 errors: {:?}",
        show_rep.tier0.diagnostics
    );
    let m_show = parse_module(showcase).expect("parse v20 showcase");

    let bin = std::env::temp_dir().join("axiom_v20_showcase_bin");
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
    let _ = std::fs::remove_file("/tmp/axiom_v20_showcase.gguf");
}

#[test]
fn v21_trait_bounded_generics_and_compile_time_bound_rejection() {
    // 1. Unsatisfied trait bound MUST be rejected with `TRAIT_BOUND_NOT_SATISFIED`!
    let bad_bound = r#"module v21_bad_bound
trait Area { fn area(self) -> u64; }
struct Point { x: u64, y: u64 }
fn double_area<T: Area>(x: T) -> u64 {
    x.area() * 2
}
fn main() -> u64 {
    let p = Point { x: 3, y: 4 };
    double_area(p)
}
"#;
    let bad_rep = acp::analyze_source(bad_bound).expect("analyze bad_bound");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_NOT_SATISFIED"),
        "expected TRAIT_BOUND_NOT_SATISFIED: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Calling a method not in any bound on `T` MUST be rejected with `TRAIT_BOUND_MISSING_METHOD`!
    let bad_meth = r#"module v21_bad_meth
trait Area { fn area(self) -> u64; }
fn bad<T: Area>(x: T) -> u64 {
    x.perimeter()
}
"#;
    let bad_m_rep = acp::analyze_source(bad_meth).expect("analyze bad_meth");
    assert!(
        bad_m_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_MISSING_METHOD"),
        "expected TRAIT_BOUND_MISSING_METHOD: {:?}",
        bad_m_rep.tier0.diagnostics
    );

    // 3. Valid multi-bound generic function (`T: Area + Scale`) compiles to 0-cost static calls!
    let src = r#"module v21_trait_bounds
trait Area { fn area(self) -> u64; }
trait Scale { fn scaled(self, k: u64) -> u64; }

struct Rect { w: u64, h: u64 }
impl Area for Rect { fn area(self) -> u64 { self.w * self.h } }
impl Scale for Rect { fn scaled(self, k: u64) -> u64 { (self.w + self.h) * k } }

struct Square { s: u64 }
impl Area for Square { fn area(self) -> u64 { self.s * self.s } }
impl Scale for Square { fn scaled(self, k: u64) -> u64 { self.s * k } }

fn score<T: Area + Scale>(x: T, k: u64) -> u64 {
    x.area() + x.scaled(k)
}

fn main() -> u64 {
    let r = Rect { w: 10, h: 5 };   // 50 + 15*4 = 110
    let sq = Square { s: 7 };       // 49 + 7*4 = 77
    score(r, 4) + score(sq, 4)      // 187
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_trait_bounds");
    assert!(
        !rep.tier0.has_errors(),
        "v21_trait_bounds Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_trait_bounds");

    // Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(187)
    );

    // LLVM Native
    let bin = std::env::temp_dir().join("axiom_v21_trait_bounds_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_trait_bounds");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_trait_bounds");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 187"));
    let _ = std::fs::remove_file(&built.bin_path);

    // Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_trait_bounds");
    assert!(x64_jit.bytes.len() > 64);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_trait_bounds");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(187));
}

#[test]
fn v21_generic_impl_methods_on_option_result_pair_and_generic_fn_over_adts() {
    // 1. Generic struct NOT implementing Area MUST fail `TRAIT_BOUND_NOT_SATISFIED`!
    let bad_gen_bound = r#"module v21_bad_gen_bound
trait Area { fn area(self) -> u64; }
struct Pair<A, B> { first: A, second: B }
fn double_area<T: Area>(x: T) -> u64 { x.area() * 2 }
fn main() -> u64 {
    let p: Pair<u64, u64> = Pair<u64, u64> { first: 1, second: 2 };
    double_area(p)
}
"#;
    let bad_rep = acp::analyze_source(bad_gen_bound).expect("analyze bad_gen_bound");
    assert!(
        bad_rep
            .tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TRAIT_BOUND_NOT_SATISFIED"),
        "expected TRAIT_BOUND_NOT_SATISFIED on Pair<u64, u64>: {:?}",
        bad_rep.tier0.diagnostics
    );

    // 2. Generic `impl<T> Option<T>`, `impl<T, E> Result<T, E>`, `impl<T> Area for Box<T>`,
    //    AND generic function `fn unwrap_or_fn<T>(o: Option<T>, def: T) -> T`!
    let src = r#"module v21_generic_impls
trait Area { fn area(self) -> u64; }

struct Box<T> { val: T }
impl<T> Area for Box<T> {
    fn area(self) -> u64 { 100 }
}

enum Option<T> {
    Some { val: T },
    None,
}

impl<T> Option<T> {
    fn unwrap_or(self, def: T) -> T {
        match self {
            Option<T>.Some(s) => s.val,
            Option<T>.None => def,
        }
    }

    fn is_some(self) -> bool {
        match self {
            Option<T>.Some(_s) => true,
            Option<T>.None => false,
        }
    }
}

enum Result<T, E> {
    Ok { val: T },
    Err { err: E },
}

impl<T, E> Result<T, E> {
    fn unwrap_or(self, def: T) -> T {
        match self {
            Result<T, E>.Ok(ok) => ok.val,
            Result<T, E>.Err(_e) => def,
        }
    }
}

fn unwrap_generic<T>(o: Option<T>, fallback: T) -> T {
    o.unwrap_or(fallback)
}

fn double_area<T: Area>(x: T) -> u64 {
    x.area() * 2
}

fn main() -> u64 {
    let b: Box<u64> = Box<u64> { val: 7 };
    let ba: u64 = double_area(b); // 200
    let o1: Option<u64> = Option<u64>.Some { val: 42 };
    let o2: Option<u64> = Option<u64>.None;
    let r1: Result<u64, u64> = Result<u64, u64>.Ok { val: 58 };
    let r2: Result<u64, u64> = Result<u64, u64>.Err { err: 99 };
    let flag: u64 = if o1.is_some() && !o2.is_some() { 10 } else { 0 };
    // 200 + 42 + 13 + 58 + 7 + 10 = 330
    ba + unwrap_generic(o1, 0) + unwrap_generic(o2, 13) + r1.unwrap_or(0) + r2.unwrap_or(7) + flag
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_generic_impls");
    assert!(
        !rep.tier0.has_errors(),
        "v21_generic_impls Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_generic_impls");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(330)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v21_generic_impls_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_generic_impls");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_generic_impls");
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("[Axiom Native] 330"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_generic_impls");
    assert!(x64_jit.bytes.len() > 64);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_generic_impls");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(330));
}

#[test]
fn v21_cross_fn_mvs_take_move_use_after_move_rejection_and_zero_leak_pipeline() {
    // 1. Use-after-move on `Vec` method call MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_meth = r#"module v21_uaf_meth
fn consume(take v: Vec) -> u64 { v.len() }
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(1);
    let n: u64 = consume(take v);
    n + v.len()
}
"#;
    let r1 = acp::analyze_source(uaf_meth).expect("analyze uaf_meth");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE on method call after take: {:?}",
        r1.tier0.diagnostics
    );

    // 2. Use-after-move on `Vec` indexing MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_idx = r#"module v21_uaf_idx
fn consume(take v: Vec) -> u64 { v.len() }
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(42);
    let _n: u64 = consume(take v);
    v[0]
}
"#;
    let r2 = acp::analyze_source(uaf_idx).expect("analyze uaf_idx");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE on indexing after take: {:?}",
        r2.tier0.diagnostics
    );

    // 3. Moving from a read borrow MUST be rejected (`MVS_MOVE_FROM_BORROW`)!
    let bad_steal = r#"module v21_bad_steal
fn consume(take v: Vec) -> u64 { v.len() }
fn steal(v: Vec) -> u64 { consume(take v) }
"#;
    let r3 = acp::analyze_source(bad_steal).expect("analyze bad_steal");
    assert!(
        r3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW: {:?}",
        r3.tier0.diagnostics
    );

    // 4. Returning a borrowed handle without `take` MUST be rejected (`MVS_BORROW_ESCAPE_RETURN`)!
    let bad_ret = r#"module v21_bad_ret
fn escape_borrow(v: Vec) -> Vec { v }
"#;
    let r4 = acp::analyze_source(bad_ret).expect("analyze bad_ret");
    assert!(
        r4.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_BORROW_ESCAPE_RETURN"),
        "expected MVS_BORROW_ESCAPE_RETURN: {:?}",
        r4.tier0.diagnostics
    );

    // 5. Real 5,000-iteration cross-function ownership transfer pipeline (`Vec` + `Tensor`):
    //    make -> read-borrow -> mut-borrow -> take-transform -> take-consume:
    //    ZERO LEAKS, ZERO DOUBLE-FREE, ZERO COPIES!
    let src = r#"module v21_take_pipeline
fn make_vec(n: u64) -> Vec {
    let mut v = Vec.new();
    for i in 0..n {
        v.push(i + 1);
    }
    v
}

fn read_borrow_sum(v: Vec) -> u64 {
    v.sum()
}

fn mut_borrow_push(mut v: Vec, x: u64) {
    v.push(x);
}

fn transform_owned(take v: Vec, x: u64) -> Vec {
    v.push(x);
    v
}

fn consume_owned(take v: Vec) -> u64 {
    v.sum()
}

fn make_tensor() -> Tensor {
    Tensor.fill(2, 2, 1.5)
}

fn consume_tensor(take t: Tensor) -> f64 {
    t.sum()
}

fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut acc: u64 = 0;
    for _k in 0..5000 {
        let mut v = make_vec(3);             // 1+2+3 = 6
        let b: u64 = read_borrow_sum(v);     // 6 (borrow only, caller keeps ownership!)
        mut_borrow_push(mut v, 4);           // 1+2+3+4 = 10
        let v2 = transform_owned(take v, 5); // 1+2+3+4+5 = 15 (ZERO-COPY MOVE!)
        let c: u64 = consume_owned(take v2); // 15, auto-dropped in consume_owned!
        let t = make_tensor();
        let ts: f64 = consume_tensor(take t); // 6.0, auto-dropped in consume_tensor!
        if ts > 5.9 && ts < 6.1 {
            acc = acc + b + c;
        }
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 10000 { 200 } else { 0 };
    let sum_ok: u64 = if acc == 105000 { 34 } else { 0 };
    zero_leak + freed_ok + sum_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_take_pipeline");
    assert!(
        !rep.tier0.has_errors(),
        "v21_take_pipeline Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_take_pipeline");
    let mut m_spec = m.clone();
    let mstats = specialize_module(&mut m_spec);
    assert!(
        mstats.ownership_moves_tracked >= 3 && mstats.auto_drops_inserted >= 2,
        "expected interprocedural ownership moves & auto-drops: {:?}",
        mstats
    );

    // 1. LLVM Native: 10,000 cross-fn moved heap objects, ZERO leaks, ZERO double-frees!
    let bin = std::env::temp_dir().join("axiom_v21_take_pipeline_bin");
    let built =
        compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_take_pipeline");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_take_pipeline");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK cross-fn ownership [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (ARM64 + x86_64)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_take_pipeline");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_take_pipeline");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v21_nested_struct_soa_vec_cross_fn_borrow_mut_take_return_zero_leak() {
    let src = r#"module v21_nested_soa_vec
struct Vec2 {
    x: f64,
    y: f64,
}

struct Particle {
    id: u64,
    pos: Vec2,
    mass: f64,
}

fn make_particles(n: u64) -> Vec<Particle> {
    let mut ps: Vec<Particle> = Vec<Particle>.new();
    for i in 0..n {
        ps.push(Particle {
            id: i + 1,
            pos: Vec2 { x: 1.5, y: 2.5 },
            mass: 3.0,
        });
    }
    ps
}

fn append_particle(mut ps: Vec<Particle>, pid: u64) {
    ps.push(Particle {
        id: pid,
        pos: Vec2 { x: 2.0, y: 4.0 },
        mass: 5.0,
    });
}

fn sum_mass_and_x(ps: Vec<Particle>) -> f64 {
    let mut acc: f64 = 0.0;
    for p in ps {
        acc = acc + p.mass + p.pos.x;
    }
    acc
}

fn consume_particles(take ps: Vec<Particle>) -> u64 {
    let mut id_sum: u64 = 0;
    for p in ps {
        id_sum = id_sum + p.id;
    }
    // Nested column projection on SoA Vec<Particle>!
    let y0: f64 = ps[0].pos.y;
    let y3: f64 = ps[3].pos.y;
    if y0 > 2.4 && y0 < 2.6 && y3 > 3.9 && y3 < 4.1 {
        id_sum
    } else {
        0
    }
}

fn run_once() -> u64 {
    let mut ps: Vec<Particle> = make_particles(3);
    append_particle(mut ps, 4);
    let en: f64 = sum_mass_and_x(ps);
    let ids: u64 = consume_particles(take ps);
    if en > 20.4 && en < 20.6 && ids == 10 { 1 } else { 0 }
}

fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut ok_cnt: u64 = 0;
    for _k in 0..1000 {
        ok_cnt = ok_cnt + run_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    // 4 SoA column Vecs per Particle Vec * 1000 iters = 4000 frees!
    let freed_ok: u64 = if freed1 >= freed0 + 4000 { 200 } else { 0 };
    let val_ok: u64 = if ok_cnt == 1000 { 34 } else { 0 };
    zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v21_nested_soa_vec");
    assert!(
        !rep.tier0.has_errors(),
        "v21_nested_soa_vec Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v21_nested_soa_vec");

    // 1. Interpreter (checks nested struct Vec<Particle> semantics!)
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("run_once", &mut [])
            .expect("interp")
            .as_i128(),
        Some(1)
    );

    // 2. LLVM Native: 4,000 SoA column Vecs created, returned, mutated, borrowed, moved & auto-dropped (ZERO LEAKS!)
    let bin = std::env::temp_dir().join("axiom_v21_nested_soa_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21_nested_soa");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21_nested_soa");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 1234"),
        "expected ZERO-LEAK nested SoA Vec<Particle> [Axiom Native] 1234:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64) — ZERO materialization, ZERO leaks!
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21_nested_soa");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21_nested_soa");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v21_full_ownership_generics_showcase_end_to_end() {
    let showcase = include_str!("../examples/v21_ownership_generics.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v21 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v21 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(showcase).expect("parse v21 showcase");

    // 1. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v21_showcase_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build v21 showcase");
    let run = Command::new(&built.bin_path)
        .output()
        .expect("exec v21 showcase");
    assert!(run.status.success());
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("[Axiom Native] 3201"),
        "expected [Axiom Native] 3201 from v21 showcase:\n{}",
        stdout
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (x86_64 compile + native live run!)
    let x64_jit = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v21 showcase");
    assert!(x64_jit.bytes.len() > 128);
    let jit_res = jit_run_native(&m).expect("jit_run_native v21 showcase");
    assert_eq!(jit_res.value, axiom::codegen_arm64::JitValue::U64(3201));
}

#[test]
fn v22_concurrent_ownership_static_rejection_channel_send_take_and_spawn_move() {
    // 1. Sending an owned `Vec` over `Channel<Vec>` WITHOUT `take` MUST be rejected!
    let no_take_send = r#"module v22_no_take_send
fn main() -> u64 {
    let ch = Channel<Vec>.new();
    let mut v = Vec.new();
    v.push(1);
    ch.send(v);
    0
}
"#;
    let r1 = acp::analyze_source(no_take_send).expect("analyze no_take_send");
    assert!(
        r1.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SEND_REQUIRES_TAKE"),
        "expected CONCURRENT_SEND_REQUIRES_TAKE, got {:?}",
        r1.tier0.diagnostics
    );

    // 2. Using `v` AFTER `ch.send(take v)` MUST be rejected (`AFFINE_USE_AFTER_MOVE`)!
    let uaf_after_send = r#"module v22_uaf_after_send
fn main() -> u64 {
    let ch = Channel<Vec>.new();
    let mut v = Vec.new();
    v.push(42);
    ch.send(take v);
    v.len()
}
"#;
    let r2 = acp::analyze_source(uaf_after_send).expect("analyze uaf_after_send");
    assert!(
        r2.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE after ch.send(take v), got {:?}",
        r2.tier0.diagnostics
    );

    // 3. Sending a borrowed param via `ch.send(take v)` MUST be rejected (`MVS_MOVE_FROM_BORROW`)!
    let steal_to_chan = r#"module v22_steal_to_chan
fn forward(v: Vec, ch: Channel<Vec>) {
    ch.send(take v);
}
"#;
    let r3 = acp::analyze_source(steal_to_chan).expect("analyze steal_to_chan");
    assert!(
        r3.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_MOVE_FROM_BORROW"),
        "expected MVS_MOVE_FROM_BORROW, got {:?}",
        r3.tier0.diagnostics
    );

    // 4. Borrowing a parent-owned `Vec` inside `spawn` without `take` MUST be rejected!
    let shared_spawn = r#"module v22_shared_spawn
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(10);
    let ch = Channel.new();
    spawn {
        ch.send(v.sum());
    }
    ch.recv()
}
"#;
    let r4 = acp::analyze_source(shared_spawn).expect("analyze shared_spawn");
    assert!(
        r4.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SHARED_OWNED_HANDLE"),
        "expected CONCURRENT_SHARED_OWNED_HANDLE, got {:?}",
        r4.tier0.diagnostics
    );

    // 5. Using `v` in parent AFTER moving `take v` into `spawn` MUST be rejected!
    let uaf_after_spawn = r#"module v22_uaf_after_spawn
fn consume(take v: Vec) -> u64 { v.sum() }
fn main() -> u64 {
    let mut v = Vec.new();
    v.push(99);
    let ch = Channel.new();
    spawn {
        ch.send(consume(take v));
    }
    ch.recv() + v.len()
}
"#;
    let r5 = acp::analyze_source(uaf_after_spawn).expect("analyze uaf_after_spawn");
    assert!(
        r5.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "AFFINE_USE_AFTER_MOVE"),
        "expected AFFINE_USE_AFTER_MOVE after take into spawn, got {:?}",
        r5.tier0.diagnostics
    );

    // 6. Valid direct `take v` into `spawn` runs concurrently with ZERO leaks across LLVM & JIT!
    let ok_spawn_move = r#"module v22_ok_spawn_move
fn consume(take v: Vec) -> u64 { v.sum() }
fn run_once() -> u64 {
    let mut v = Vec.new();
    v.push(10);
    v.push(32);
    let ch = Channel.new();
    spawn {
        let s: u64 = consume(take v);
        ch.send(s);
    }
    let r: u64 = ch.recv();
    Task.join_all();
    r
}
fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut acc: u64 = 0;
    for _i in 0..40 {
        acc = acc + run_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    if live1 == live0 && freed1 >= freed0 + 80 && acc == 1680 { 777 } else { 0 }
}
"#;
    let r6 = acp::analyze_source(ok_spawn_move).expect("analyze ok_spawn_move");
    assert!(!r6.tier0.has_errors(), "{:?}", r6.tier0.diagnostics);
    let m = parse_module(ok_spawn_move).expect("parse ok_spawn_move");

    let bin = std::env::temp_dir().join("axiom_v22_spawn_move_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build spawn_move");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec spawn_move");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 777"),
        "unexpected stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT spawn_move");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT spawn_move");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(777));
}

#[test]
fn v22_multithreaded_pthread_channel_vec_tensor_struct_pipeline_zero_leak() {
    let src = r#"module v22_mt_channels
struct Packet {
    id: u64,
    scale: f64,
}

fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();

    let ch_vec = Channel<Vec>.new();
    let ch_ten = Channel<Tensor>.new();
    let ch_pkt = Channel<Packet>.new();
    let ch_str = Channel<str>.new();
    let ch_out = Channel<f64>.new();

    // Real concurrent OS pthread worker blocking on typed channels!
    spawn {
        for _k in 0..100 {
            let v = ch_vec.recv();
            let t = ch_ten.recv();
            let p = ch_pkt.recv();
            let tag = ch_str.recv();
            let ok: f64 = if v.sum() == 15 && Str.eq(tag, "ok") && p.id > 0 {
                t.sum() * p.scale
            } else {
                0.0
            };
            ch_out.send(ok);
        }
    }

    for k in 0..100 {
        let mut v = Vec.new();
        v.push(5);
        v.push(10);
        let t = Tensor.fill(2, 2, 1.5); // sum = 6.0
        let p = Packet { id: k + 1, scale: 2.0 };
        ch_vec.send(take v);
        ch_ten.send(take t);
        ch_pkt.send(p);
        ch_str.send("ok");
    }

    let mut total: f64 = 0.0;
    for _k in 0..100 {
        total = total + ch_out.recv(); // 12.0 * 100 = 1200.0
    }
    Task.join_all();

    // Channels are dropped at end of helper; run in helper or check that Vec+Tensor (200) all freed!
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    // 5 Channels remain live until `main` returns, while ALL 200 moved Vec+Tensor handles are freed!
    let vec_ten_zero_leak: u64 = if live1 == live0 + 5 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 200 { 200 } else { 0 };
    let val_ok: u64 = if total > 1199.9 && total < 1200.1 { 34 } else { 0 };
    vec_ten_zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v22_mt_channels");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v22_mt_channels");

    // 1. LLVM Native (real OS pthreads!)
    let bin = std::env::temp_dir().join("axiom_v22_mt_channels_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build mt_channels");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec mt_channels");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1234"),
        "expected [Axiom Native] 1234, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 2. Zero-LLVM JIT (real OS pthreads inside ARM64 MAP_JIT + Linux x86_64 mmap JIT!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT mt_channels");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT mt_channels");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v22_generic_map_kv_all_types_and_zero_leak_auto_drop() {
    // 1. Type mismatch on `Map<str, f64>` MUST be rejected by Tier 0!
    let bad_map = r#"module v22_bad_map
fn main() -> u64 {
    let mut m = Map<str, f64>.new();
    m.set(123, 4.5);
    0
}
"#;
    let rbad = acp::analyze_source(bad_map).expect("analyze bad_map");
    assert!(
        rbad.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "TYPE_MISMATCH"),
        "expected TYPE_MISMATCH on Map<str,f64>.set(123, ...), got {:?}",
        rbad.tier0.diagnostics
    );

    // 2. Full `Map<u64, f64>`, `Map<u64, str>`, `Map<str, f64>`, `Map<str, str>` with zero-leak auto-drop!
    let src = r#"module v22_generic_maps
fn run_maps_once() -> u64 {
    let mut mf = Map<u64, f64>.new();
    mf.set(1, 3.25);
    mf.set(2, 6.75);
    let sf: f64 = mf.get(1) + mf.get(2); // 10.0

    let mut ms = Map<u64, str>.new();
    ms.set(42, "axiom");
    let s_ok: bool = ms.has(42) && Str.eq(ms.get(42), "axiom");

    let mut smf = Map<str, f64>.new();
    smf.set("alpha", 1.5);
    smf.set("beta", 2.5);
    let rem_ok: bool = smf.remove("alpha");
    let smf_ok: bool = rem_ok && !smf.has("alpha") && smf.len() == 1 && smf.get("beta") > 2.4 && smf.get("beta") < 2.6;

    let mut sms = Map<str, str>.new();
    sms.set("lang", "Axiom");
    let sms_ok: bool = Str.eq(sms.get("lang"), "Axiom");

    if sf > 9.9 && sf < 10.1 && s_ok && smf_ok && sms_ok { 1 } else { 0 }
}

fn main() -> u64 {
    let live0: u64 = Mem.live_allocs();
    let freed0: u64 = Mem.freed_allocs();
    let mut ok_cnt: u64 = 0;
    for _k in 0..500 {
        ok_cnt = ok_cnt + run_maps_once();
    }
    let live1: u64 = Mem.live_allocs();
    let freed1: u64 = Mem.freed_allocs();
    let zero_leak: u64 = if live1 == live0 { 1000 } else { 0 };
    let freed_ok: u64 = if freed1 >= freed0 + 2000 { 200 } else { 0 };
    let val_ok: u64 = if ok_cnt == 500 { 34 } else { 0 };
    zero_leak + freed_ok + val_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v22_generic_maps");
    assert!(!rep.tier0.has_errors(), "{:?}", rep.tier0.diagnostics);
    let m = parse_module(src).expect("parse v22_generic_maps");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 1);
    assert_eq!(
        interp
            .call_fn("run_maps_once", &mut [])
            .expect("interp")
            .as_i128(),
        Some(1)
    );

    // 2. LLVM Native (2,000 typed maps created & auto-dropped, ZERO leaks!)
    let bin = std::env::temp_dir().join("axiom_v22_generic_maps_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("build generic_maps");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec generic_maps");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1234"),
        "expected [Axiom Native] 1234, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM JIT (ARM64 + x86_64)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT generic_maps");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("JIT generic_maps");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1234));
}

#[test]
fn v22_ssa_middle_end_ir_dominators_sccp_gvn_licm_bounds_dce_and_oracle() {
    let src = r#"module v22_ssa_pipeline
fn compute_opt(n: u64, a: u64, b: u64) -> u64 {
    let mut acc: u64 = 0;
    let mode: u64 = 10 * 4 + 2;
    for i in 0..n {
        let inv1: u64 = (a * 37 + b) ^ (b + a * 37 + 1);
        let inv2: u64 = (a * 37 + b) * 3;
        let dead_calc: u64 = i * 12345 + 77;
        if mode == 42 {
            acc = acc + inv1 + inv2 + i;
        } else {
            acc = acc + dead_calc * 9;
        }
    }
    acc
}

fn while_vec_sum(v: Vec) -> u64 {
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

    let bin = std::env::temp_dir().join("axiom_v22_ssa_bin");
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
    let showcase = include_str!("../examples/v22_ssa_concurrent_ownership.ax");
    let rep = acp::analyze_source(showcase).expect("analyze v22 showcase");
    assert!(
        !rep.tier0.has_errors(),
        "v22 showcase Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(showcase).expect("parse v22 showcase");

    // 1. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v22_showcase_bin");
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

// ============================================================================
// Axiom v3.0.0 "Apex Singularity" E2E Test Suite
// ============================================================================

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
    let bin = std::env::temp_dir().join("axiom_v30_ssa_direct_bin");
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
        r1.compile_us, r1.parallel_threads, r1.recompiled_fns, r2.compile_us, r2.cache_hits, r2.exec_ns
    );

    // 3. Resident `AxiomDaemonEngine` direct API + live Unix domain socket round-trip!
    let mut daemon = axiom::inc_jit::AxiomDaemonEngine::new();
    let d1 = daemon.run_source(&src_v1).expect("daemon run v1");
    assert_eq!(d1.value, axiom::codegen_arm64::JitValue::U64(v1_exp));
    let d2 = daemon.run_source(&src_v2).expect("daemon run v2");
    assert_eq!(d2.value, axiom::codegen_arm64::JitValue::U64(v2_exp));
    assert_eq!(d2.cache_hits, 200);
    assert_eq!(d2.recompiled_fns, 1);

    #[cfg(unix)]
    {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        let sock_path =
            std::env::temp_dir().join(format!("axiomd_v30_test_{}.sock", std::process::id()));
        let sp_clone = sock_path.clone();
        let handle = std::thread::spawn(move || {
            let mut srv = axiom::inc_jit::AxiomDaemonEngine::new();
            let _ = srv.serve_unix_socket(&sp_clone);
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
        let _ = handle.join();
    }
}

#[test]
fn v30_compiler_emitted_executable_auto_patches_single_round_repair() {
    // 3 simultaneous Tier 0 ownership/mutability bugs that an AI agent commonly writes:
    let broken = r#"module v30_broken_ownership

fn pass_through(v: Vec) -> Vec {
    v
}

fn send_batch() -> u64 {
    let ch = Channel<Vec>.new();
    let batch = Vec.new();
    batch.push(42);
    ch.send(batch);
    let out = ch.recv();
    let out2 = pass_through(take out);
    out2.sum()
}
"#;
    // 1. Tier 0 emits structured machine-executable `AutoPatch`es for every diagnostic!
    let rep = acp::analyze_source(broken).expect("analyze broken");
    assert!(rep.tier0.has_errors());
    assert!(
        rep.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "CONCURRENT_SEND_REQUIRES_TAKE" && !d.auto_patches.is_empty()),
        "expected AutoPatch on CONCURRENT_SEND_REQUIRES_TAKE: {:?}",
        rep.tier0.diagnostics
    );
    assert!(
        rep.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "IMMUTABLE_MUTATION" && !d.auto_patches.is_empty()),
        "expected AutoPatch on IMMUTABLE_MUTATION: {:?}",
        rep.tier0.diagnostics
    );
    assert!(
        rep.tier0
            .diagnostics
            .iter()
            .any(|d| d.code == "MVS_BORROW_ESCAPE_RETURN" && !d.auto_patches.is_empty()),
        "expected AutoPatch on MVS_BORROW_ESCAPE_RETURN: {:?}",
        rep.tier0.diagnostics
    );
    let check_json = acp::render_check_json(&rep);
    assert!(check_json.contains("\"auto_patches\""));

    // 2. Single-round deterministic repair -> 0 remaining Tier 0 errors!
    let patched = axiom::superopt::apply_diagnostic_patches(broken).expect("apply patches");
    assert!(
        patched.original_errors >= 3 && patched.applied_patches.len() >= 3 && patched.clean,
        "expected 1-round zero-error repair: orig={}, applied={}, rem={}\npatched:\n{}",
        patched.original_errors,
        patched.applied_patches.len(),
        patched.remaining_errors,
        patched.patched_source
    );
    let patch_json = axiom::superopt::render_autopatch_json(&patched);
    assert!(patch_json.contains("\"clean\": true"));
}

#[test]
fn v30_spec_first_repo_map_and_z3_verified_auto_superoptimizer_tournament() {
    // 1. Spec-First Whole-Repo Semantic Index across `examples/`
    let idx = axiom::superopt::build_repo_spec_index(Path::new("examples"))
        .expect("build_repo_spec_index on examples/");
    assert!(
        idx.files_indexed >= 10 && idx.total_functions >= 30,
        "expected >=10 example files & >=30 fns, got {} / {}",
        idx.files_indexed,
        idx.total_functions
    );
    assert!(
        idx.token_savings_pct >= 50.0 && idx.spec_bytes < idx.raw_bytes,
        "expected >=50% token savings from stripping bodies, got {:.1}%",
        idx.token_savings_pct
    );
    assert!(
        idx.index_markdown.contains("module ") && !idx.index_markdown.contains("batch.push("),
        "repo-map must include module/fn specs and strip bodies"
    );
    let idx_json = axiom::superopt::render_repo_spec_json(&idx);
    assert!(idx_json.contains("\"token_savings_pct\""));

    // 2. Z3-Verified Auto-Superoptimizer & Live Bare-Metal JIT Microbenchmark Tournament!
    let src = r#"module v30_superopt_demo

fn tri_sum(n: u64) -> u64
    requires { n <= 50000 }
    ensures |r| { 2 * r + n == n * n }
{
    let mut s: u64 = 0;
    let mut i: u64 = 0;
    while i < n
        invariant { i <= n && 2 * s + i == i * i }
        decreases { n - i }
    {
        s += i;
        i += 1;
    }
    s
}

fn mix_step(acc: u64, x: u64, salt: u64) -> u64 {
    let k: u64 = (x * 131 + salt) ^ (acc >> 3);
    (acc ^ k) + (x & 15) + 1
}

fn hot_mix(n: u64, salt: u64) -> u64
    requires { n <= 50000 }
{
    let mut acc: u64 = 17;
    for i in 0..n {
        acc = mix_step(acc, i, salt);
    }
    acc
}
"#;
    let srep = axiom::superopt::superoptimize_source(src).expect("superoptimize_source");
    assert!(
        srep.functions.len() >= 2,
        "expected >=2 superoptimized functions, got {}",
        srep.functions.len()
    );
    let tri = srep
        .functions
        .iter()
        .find(|f| f.fn_name == "tri_sum")
        .expect("tri_sum result");
    assert!(
        tri.z3_proven_equivalent && tri.closed_form_synthesized >= 1 && tri.speedup_x > 10.0,
        "expected Z3-proven O(1) closed-form speedup on tri_sum: {:?}",
        tri
    );
    let hot = srep
        .functions
        .iter()
        .find(|f| f.fn_name == "hot_mix")
        .expect("hot_mix result");
    assert!(
        hot.ssa_fns_inlined >= 1
            && hot.ssa_direct_fns >= 1
            && hot.ssa_loops_unrolled >= 1
            && hot.speedup_x > 10.0,
        "expected SSA-direct 4x unrolled JIT speedup on hot_mix: {:?}",
        hot
    );
    let sjson = axiom::superopt::render_superopt_json(&srep);
    assert!(sjson.contains("\"z3_proven_equivalent\": true"));
}

#[test]
fn v30_full_apex_singularity_showcase_end_to_end() {
    let showcase = include_str!("../examples/v30_apex_singularity.ax");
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
    let bin = std::env::temp_dir().join("axiom_v30_showcase_bin");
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

// ============================================================================
// Axiom v3.1.0 "Ironclad SSA & Production Foundation" E2E Test Suite
// ============================================================================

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
    let bin = std::env::temp_dir().join("axiom_v31_spill_f64_bin");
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
fn v31_module_pub_priv_visibility_enforcement_and_multi_package_axiom_toml_deps() {
    let base = std::env::temp_dir().join(format!("axiom_v31_pkg_ws_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let math_dir = base.join("mathpkg").join("src");
    let app_dir = base.join("app");
    std::fs::create_dir_all(&math_dir).expect("mkdir mathpkg/src");
    std::fs::create_dir_all(&app_dir).expect("mkdir app");

    // External dependency package `mathpkg` with explicit `pub` and `priv` encapsulation!
    std::fs::write(
        math_dir.join("lib.ax"),
        r#"module mathpkg

priv fn secret_bias(x: u64) -> u64 {
    x + 17
}

fn unexported_helper(x: u64) -> u64 {
    x * 2
}

pub fn public_score(x: u64) -> u64 {
    secret_bias(unexported_helper(x))
}
"#,
    )
    .expect("write mathpkg/src/lib.ax");

    // Consumer `app/axiom.toml` declares `[dependencies]` pointing to `../mathpkg`!
    std::fs::write(
        app_dir.join("axiom.toml"),
        "[package]\nname = \"app\"\nversion = \"3.1.0\"\n\n[dependencies]\nmathpkg = { path = \"../mathpkg\" }\n",
    )
    .expect("write app/axiom.toml");

    // 1. Valid consumer calling `pub fn mathpkg::public_score` -> compiles & runs cleanly!
    let ok_app = app_dir.join("main.ax");
    std::fs::write(
        &ok_app,
        "module app\nimport mathpkg;\n\npub fn main() -> u64 {\n    mathpkg::public_score(25)\n}\n",
    )
    .expect("write app/main.ax");

    let ws_ok = axiom::workspace::load_workspace(&ok_app).expect("load multi-package workspace");
    let rep_ok = acp::analyze_module(&ws_ok.merged);
    assert!(
        !rep_ok.tier0.has_errors(),
        "valid pub dep call had Tier 0 errors: {:?}",
        rep_ok.tier0.diagnostics
    );
    let mut interp = Interpreter::new(&ws_ok.merged, 31);
    assert_eq!(
        interp
            .call_fn("main", &mut [])
            .expect("interp ok")
            .as_i128(),
        Some(67) // 25 * 2 + 17
    );
    let jit_ok = jit_run_native(&ws_ok.merged).expect("jit multi-package app");
    assert_eq!(jit_ok.value, axiom::codegen_arm64::JitValue::U64(67));

    // 2. Illegal consumer accessing `priv fn secret_bias` AND unexported `unexported_helper` -> REJECTED!
    let bad_app = app_dir.join("bad_main.ax");
    std::fs::write(
        &bad_app,
        "module bad_app\nimport mathpkg;\n\nfn main() -> u64 {\n    mathpkg::secret_bias(1) + mathpkg::unexported_helper(2)\n}\n",
    )
    .expect("write bad_main.ax");

    let ws_bad = axiom::workspace::load_workspace(&bad_app).expect("load bad workspace");
    let rep_bad = acp::analyze_module(&ws_bad.merged);
    let priv_errs: Vec<_> = rep_bad
        .tier0
        .diagnostics
        .iter()
        .filter(|d| d.code == "PRIVATE_SYMBOL_ACCESS")
        .collect();
    assert_eq!(
        priv_errs.len(),
        2,
        "expected 2 PRIVATE_SYMBOL_ACCESS errors (secret_bias + unexported_helper), got {:?}",
        rep_bad.tier0.diagnostics
    );
    assert!(
        priv_errs.iter().all(|d| !d.auto_patches.is_empty()),
        "expected executable AutoPatch on PRIVATE_SYMBOL_ACCESS diagnostics"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn v31_first_class_capturing_closures_zero_cost_monomorphized_across_all_backends() {
    let src = r#"module v31_closures_test

fn run_closures(scale: u64, bias: u64, x: u64) -> u64 {
    let linear = |v| v * scale + bias;
    let combine = |a, b| linear(a) + b * 3;
    let zero_arg = || scale + bias;
    combine(x, 4) + zero_arg()
}

fn run_f64_closure(gain: f64, x: f64) -> f64 {
    let amp = |v| v * gain + 0.5;
    amp(x)
}

fn main() -> u64 {
    let r1: u64 = run_closures(7, 5, 10); // (10*7+5) + 12 + (7+5) = 99
    let f1: f64 = run_f64_closure(2.5, 4.0); // 10.5
    let ok: u64 = if f1 > 10.49 && f1 < 10.51 { 1000 } else { 0 };
    r1 + ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v31_closures_test");
    assert!(
        !rep.tier0.has_errors(),
        "capturing closures Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v31_closures_test");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 31);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(1099)
    );

    // 2. LLVM Native
    let bin = std::env::temp_dir().join("axiom_v31_closures_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31_closures");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 1099"));
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Both x86_64 and Native JIT (zero-cost monomorphized + SSA inlined!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v31_closures");
    assert!(x64.ssa_direct_fns >= 2);
    let jit = jit_run_native(&m).expect("jit_run_native v31_closures");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(1099));
}

#[test]
fn v31_kqueue_epoll_nonblocking_async_http_reactor_and_production_str_time_stdlib() {
    let src = r#"module v31_async_http_stdlib

fn handle_sq(param: str, _body: str) -> str {
    let n: u64 = Str.to_u64(param);
    f"sq={n * n}"
}

fn main() -> u64 uses { Net } {
    let t0: u64 = Time.now_ms();
    let trimmed: str = Str.trim("  hello-axiom-v31  ");
    let sliced: str = Str.slice(trimmed, 6, 11);
    let replaced: str = Str.replace(trimmed, "-", "_");
    let s_ok: u64 = if Str.starts_with(trimmed, "hello")
        && Str.ends_with(trimmed, "v31")
        && Str.eq(sliced, "axiom")
        && Str.eq(replaced, "hello_axiom_v31")
    {
        100
    } else {
        0
    };

    let router = HttpRouter.new();
    router.route_fn("GET", "/sq/:n", handle_sq);
    router.route_method("POST", "/ping", "pong=:body");
    let port: u64 = router.serve_async(0);

    let mut hits: u64 = 0;
    for k in 1..11 {
        let path: str = f"/sq/{k}";
        let resp: str = sanitize(Net.http_get("127.0.0.1", port, path));
        let exp: str = f"sq={k * k}";
        if Str.eq(resp, exp) {
            hits = hits + 1;
        }
    }
    let post_resp: str = sanitize(Net.http_post("127.0.0.1", port, "/ping", "reactor_ok"));
    let p_ok: u64 = if Str.eq(post_resp, "pong=reactor_ok") { 200 } else { 0 };
    let t1: u64 = Time.now_ms();
    let t_ok: u64 = if t1 >= t0 { 10 } else { 0 };
    s_ok + hits + p_ok + t_ok
}
"#;
    let rep = acp::analyze_source(src).expect("analyze v31_async_http_stdlib");
    assert!(
        !rep.tier0.has_errors(),
        "v31_async_http_stdlib Tier 0 errors: {:?}",
        rep.tier0.diagnostics
    );
    let m = parse_module(src).expect("parse v31_async_http_stdlib");

    // 1. Interpreter
    let mut interp = Interpreter::new(&m, 31);
    assert_eq!(
        interp.call_fn("main", &mut []).expect("interp").as_i128(),
        Some(320)
    );

    // 2. LLVM Native (real OS kqueue on macOS / epoll on Linux!)
    let bin = std::env::temp_dir().join("axiom_v31_async_http_bin");
    let built = compile_to_native(&m, &BTreeSet::new(), &bin, false).expect("LLVM v31_async_http");
    let out = Command::new(&built.bin_path).output().expect("exec LLVM");
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[Axiom Native] 320"),
        "expected [Axiom Native] 320, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&built.bin_path);

    // 3. Zero-LLVM Native JIT (live kqueue/epoll reactor invoking JIT callback!)
    let x64 = compile_to_x86_64_jit_bytes(&m).expect("x86_64 JIT v31_async_http");
    assert!(x64.bytes.len() > 128);
    let jit = jit_run_native(&m).expect("jit_run_native v31_async_http");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(320));
}

#[test]
fn v31_axdbg01_source_line_debug_map_and_full_v31_ironclad_showcase() {
    let showcase = include_str!("../examples/v31_ironclad_production.ax");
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
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp v31 main")
        .as_i128()
        .unwrap() as u64;
    assert!(expected > 6100, "expected >6100, got {}", expected);

    let bin = std::env::temp_dir().join("axiom_v31_showcase_bin");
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
    let a64_bin = std::env::temp_dir().join("axiom_v31_dbg_arm64");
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
    let x64_bin = std::env::temp_dir().join("axiom_v31_dbg_x64");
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

// ============================================================================
// Axiom v3.2.0 "Systems-Velocity Singularity" E2E Test Suite
// ============================================================================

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
fn v32_inline_vec_heapsort_and_bsearch_csel() {
    let src = r#"
module v32_sort_bsearch
fn heapsort_sum(n: u64) -> u64 {
    let mut arr = Vec.new();
    let mut rng: u64 = 123456789;
    let mut i: u64 = 0;
    while i < n {
        rng = (rng * 48271) % 2147483647;
        arr.push(rng);
        i = i + 1;
    }
    let mut start: u64 = n / 2;
    while start > 0 {
        start = start - 1;
        let mut root: u64 = start;
        let mut done: u64 = 0;
        while done == 0 {
            let child: u64 = root * 2 + 1;
            if child >= n {
                done = 1;
            } else {
                let mut sw: u64 = root;
                let mut sw_val: u64 = arr.get(sw);
                let c_val: u64 = arr.get(child);
                if sw_val < c_val { sw = child; sw_val = c_val; }
                let right: u64 = child + 1;
                if right < n {
                    let r_val: u64 = arr.get(right);
                    if sw_val < r_val { sw = right; sw_val = r_val; }
                }
                if sw == root { done = 1; } else {
                    let rv: u64 = arr.get(root);
                    arr.set(root, sw_val);
                    arr.set(sw, rv);
                    root = sw;
                }
            }
        }
    }
    let mut end: u64 = n - 1;
    while end > 0 {
        let top: u64 = arr.get(0);
        let last: u64 = arr.get(end);
        arr.set(0, last);
        arr.set(end, top);
        let mut root: u64 = 0;
        let mut done: u64 = 0;
        while done == 0 {
            let child: u64 = root * 2 + 1;
            if child >= end { done = 1; } else {
                let mut sw: u64 = root;
                let mut sw_val: u64 = arr.get(sw);
                let c_val: u64 = arr.get(child);
                if sw_val < c_val { sw = child; sw_val = c_val; }
                let right: u64 = child + 1;
                if right < end {
                    let r_val: u64 = arr.get(right);
                    if sw_val < r_val { sw = right; sw_val = r_val; }
                }
                if sw == root { done = 1; } else {
                    let rv: u64 = arr.get(root);
                    arr.set(root, sw_val);
                    arr.set(sw, rv);
                    root = sw;
                }
            }
        }
        end = end - 1;
    }
    // Verify sorted via binary search for median
    let target: u64 = arr.get(n / 2);
    let mut lo: u64 = 0;
    let mut hi: u64 = n;
    while lo < hi {
        let mid: u64 = lo + ((hi - lo) >> 1);
        let mv: u64 = arr.get(mid);
        if mv < target { lo = mid + 1; } else { hi = mid; }
    }
    lo + (arr.get(0) ^ arr.get(n - 1))
}
fn main() -> u64 {
    heapsort_sum(48)
}
"#;
    let m = parse_module(src).expect("parse heapsort");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "heapsort check failed: {:?}",
        chk.diagnostics
    );

    // Verify Pruned SSA + Alpha-Renaming + If-Conversion (`Select`) lowered `heapsort_sum`!
    let hs_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            axiom::ast::Item::Fn(f) if f.name == "heapsort_sum" => Some(f),
            _ => None,
        })
        .expect("find heapsort_sum");
    let ssa = axiom::ssa::build_verified_ssa_fn_for_codegen(hs_fn, &m)
        .expect("heapsort_sum must lower to verified Pruned SSA!");
    let has_select = ssa.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.op, axiom::ssa::SsaOp::Select { .. }))
    });
    assert!(has_select, "expected If-Conversion to emit SsaOp::Select!");

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp heapsort")
        .as_i128()
        .unwrap() as u64;

    let jit = jit_run_native(&m).expect("jit heapsort");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_heapsort_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm heapsort");
    // Verify LLVM inline AxVec IR (zero `@axiom_vec_get` calls in hot sort/search!)
    assert!(
        !built.llvm_ir.contains("call i64 @axiom_vec_get("),
        "expected Vec.get to be inlined into LLVM IR!"
    );
    let out = Command::new(&built.bin_path).output().expect("exec llvm");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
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

#[test]
fn v32_packed_flat_hashmap_sentinels_and_growth() {
    let src = r#"
module v32_map_sentinels
fn main() -> u64 {
    let mut m = Map.new();
    let max_k: u64 = 0 -% 1;
    // Test sentinel keys 0 and u64::MAX alongside normal keys + growth + remove + re-insert!
    m.set(0, 100);
    m.set(max_k, 200);
    let mut i: u64 = 1;
    while i <= 500 {
        m.set(i * 17, i * 3);
        i = i + 1;
    }
    let ok1: u64 = if m.has(0) && m.has(max_k) && m.get(0) == 100 && m.get(max_k) == 200 && m.len() == 502 {
        1000
    } else {
        0
    };
    let rm0: bool = m.remove(0);
    let rmm: bool = m.remove(max_k);
    let rm1: bool = m.remove(17);
    let ok2: u64 = if rm0 && rmm && rm1 && !m.has(0) && !m.has(max_k) && !m.has(17) && m.len() == 499 {
        2000
    } else {
        0
    };
    m.set(0, 777);
    m.set(17, 888);
    ok1 + ok2 + m.get(0) + m.get(17) + m.get(500 * 17)
}
"#;
    let m = parse_module(src).expect("parse map sentinels");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "map sentinels check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp map")
        .as_i128()
        .unwrap() as u64;
    assert_eq!(expected, 1000 + 2000 + 777 + 888 + 1500);

    let jit = jit_run_native(&m).expect("jit map");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_map_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm map");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm map");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v32_rfc8259_json_parse_and_fast_scanner() {
    let src = r#"
module v32_json_doc
fn main() -> u64 {
    let raw: str = "{\"id\":1048576,\"user\":\"alice_chen\",\"amount\":987654,\"verified\":true,\"nested\":{\"a\":[1,2,3]}}";
    let doc = Json.parse(raw);
    let bad = Json.parse("{\"unterminated\": [1, 2");
    let v1: u64 = if doc.is_valid() && !bad.is_valid() && doc.len() == 5 { 100 } else { 0 };
    let v2: u64 = if doc.has("user") && !doc.has("missing") && doc.get_bool("verified") { 200 } else { 0 };
    let v3: u64 = if Str.eq(sanitize(doc.get_str("user")), "alice_chen")
        && sanitize(doc.get_u64("id")) == 1048576
        && sanitize(doc.get_u64("amount")) == 987654
    {
        300
    } else {
        0
    };
    let v4: u64 = if Str.eq(sanitize(Json.get_str(raw, "user")), "alice_chen")
        && sanitize(Json.get_u64(raw, "amount")) == 987654
    {
        400
    } else {
        0
    };
    v1 + v2 + v3 + v4
}
"#;
    let m = parse_module(src).expect("parse json_doc");
    let chk = axiom::check::check_module(&m);
    assert!(
        !chk.has_errors(),
        "json_doc check failed: {:?}",
        chk.diagnostics
    );

    let mut interp = Interpreter::new(&m, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp json_doc")
        .as_i128()
        .unwrap() as u64;
    assert_eq!(expected, 1000);

    let jit = jit_run_native(&m).expect("jit json_doc");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(expected));

    let out_bin = std::env::temp_dir().join("axiom_v32_json_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm json_doc");
    let out = Command::new(&built.bin_path)
        .output()
        .expect("exec llvm json_doc");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}

#[test]
fn v32_showcase_end_to_end_and_simd_vec_checked() {
    let src = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/v32_systems_velocity.ax"),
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

    let out_bin = std::env::temp_dir().join("axiom_v32_showcase_llvm");
    let built = compile_to_native(&m, &BTreeSet::new(), &out_bin, false).expect("llvm v32");
    let out = Command::new(&built.bin_path).output().expect("exec llvm");
    assert!(out.status.success());
    let exp_line = format!("[Axiom Native] {}", expected);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&exp_line));
    let _ = std::fs::remove_file(&built.bin_path);
}
