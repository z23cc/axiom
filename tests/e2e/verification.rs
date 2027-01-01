use super::*;

#[test]
fn billing_proven_passes_tier0_z3_and_runs_deterministically() {
    let src = include_str!("../../examples/billing/billing_proven.ax");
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
    let src = include_str!("../../examples/billing/billing_buggy_overflow.ax");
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
    let src = include_str!("../../examples/verification/tier0_safety_demo.ax");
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
fn tier2_deterministic_sim_finds_and_shrinks_bug() {
    let src = include_str!("../../examples/verification/sim_counterexample.ax");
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
    let src = include_str!("../../examples/billing/billing_proven.ax");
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
    assert!(
        bad_v
            .counterexample
            .as_ref()
            .unwrap()
            .fault
            .contains("callee_precondition_violated(calc_fee)")
    );
}

#[test]
fn inductive_loop_invariant_proves_while_loop_in_z3() {
    let src = include_str!("../../examples/verification/inductive_loop_proof.ax");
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
    (2 * a) + (2 * b)
}
"#;
    let mut m = parse_module(src).unwrap();
    let stats = optimize_module(&mut m);
    assert!(stats.translation_validations_proven >= 2);
}

#[test]
fn cluster_chaos_simulator_catches_and_shrinks_duplicate_bug_and_verifies_idempotent_fix() {
    // 1. Buggy non-idempotent protocol -> chaos simulator catches duplicate credit & shrinks trace!
    let buggy_src = include_str!("../../examples/distributed_buggy.ax");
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
    let fixed_src = include_str!("../../examples/distributed_idempotent.ax");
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
    let raw = Fs.read_text(p).unwrap_or("");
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
    let tmp_txt = temp_path("axiom_v16_fs_json_test.json");
    let tmp_str = tmp_txt.display().to_string().replace('\\', "\\\\");
    let ok_fs = format!(
        r#"module ok_fs
fn main() -> u64 uses {{ Fs }} {{
    let p = "{}";
    let head = "{{\"port\": ";
    let tail = "8080}}";
    let payload = f"{{head}}{{tail}}";
    let wrote = Fs.write_text(p, payload);
    let raw = sanitize(Fs.read_text(p).unwrap_or(""));
    let has_port = raw.contains("8080");
    let port_num = sanitize(Json.get_u64(raw, "port"));
    if wrote && has_port {{
        return port_num + "42".parse_u64().unwrap_or(0);
    }}
    0
}}
"#,
        tmp_str
    );
    let m = parse_module(&ok_fs).expect("parse ok_fs");
    let bin = temp_path("axiom_v16_fs_json_bin");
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
fn v19_z3_termination_proofs_decreases_proves_terminating_and_rejects_infinite() {
    // 1. Proven terminating recursive fn + terminating while loop
    let ok_src = r#"module v19_term_ok
fn sum_down(n: u64) -> u64
    requires { n <= 1000 }
    ensures |r| { r <= n * 1000 }
    decreases { n }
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
        decreases { n - i }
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
    decreases { n }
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
        decreases { n - i }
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
