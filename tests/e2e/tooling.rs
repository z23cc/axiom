use super::*;

#[test]
fn csg_slicing_and_typed_holes_work_for_ai_agents() {
    let src = include_str!("../../examples/ai_typed_holes.ax");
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
fn transactional_patch_locks_axioms_rolls_back_buggy_and_commits_proven() {
    let src = include_str!("../../examples/ai_typed_holes.ax");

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
fn a_patch_does_not_fill_a_hole_with_a_hole() {
    let src = "module m\nfn f(x: u64) -> u64 { ?h1 }\n";
    let mut faults = Vec::new();
    for (expr, good) in [("1 + x", true), ("1 + ?h2", false), ("1 + ?h1", false)] {
        let fill = PatchOp::FillHole {
            fn_name: "f".into(),
            hole_id: "h1".into(),
            expr_src: expr.into(),
        };
        let rep = apply_transactional_patch(src, &fill).unwrap();
        if rep.committed != good {
            faults.push(format!("{expr}: {}", rep.summary));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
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
fn autofix_repairs_effects_overflow_and_synthesizes_hole_to_proven() {
    let src = include_str!("../../examples/verification/autofix_messy_draft.ax");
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
fn autofix_repairs_syntax_slips_only_in_code_and_only_if_there_are_any() {
    let dir = std::env::temp_dir().join(format!("axiom_autofix_slips_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("lib.ax"),
        "module lib\npub fn pay(x: u64) -> u64 { x }\n",
    )
    .unwrap();
    let program = axiom::ai::program::Program::at(&dir.join("m.ax"));
    let mut faults = Vec::new();
    for body in [
        "/* the 6\" pipe */\nfn main() -> u64 { Str.len(\"std::io -> ()\") }",
        "effect E { fn note(op: u64) -> u64; }\nfn main() -> u64 { 1 }",
        "fn f(elif: u64) -> u64 { let op = elif; op }",
        "import lib;\nfn main() -> u64 { lib::pay(2) }",
    ] {
        let src = format!("module m\n{body}\n");
        parse_module(&src).unwrap();
        match axiom::autofix::auto_fix(&program, &src) {
            Ok(fixed) if fixed.fixed_source == src => {}
            other => faults.push(format!("{src} became {other:?}")),
        }
    }
    let slips = r#"module m
import lib;
/* the 6" pipe */
effect E { op note(op: u64) -> u64; }
enum Shape { Dot, Line }
fn f(x: u64) -> u64 {
    let s := "a := Shape::Dot elif"; // x := Shape::Dot elif
    let d = Shape::Dot;
    if x == 1 { lib::pay(2) } elif x == 2 { 3 } else { s.len() }
}
"#;
    let repaired = slips
        .replace("op note", "fn note")
        .replace("s :=", "s =")
        .replace("let d = Shape::", "let d = Shape.")
        .replace("} elif", "} else if");
    match axiom::autofix::auto_fix(&program, slips) {
        Ok(fixed) if fixed.fixed_source == repaired => {}
        other => faults.push(format!("{slips} became {other:?}")),
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn autofix_fills_a_hole_only_with_a_proof_of_its_own_function() {
    let other = "fn other(x: u64) -> u64 ensures |r| { r == x } { x }";
    for hole in [
        "fn price(cents: u64, qty: u64) -> u64 { ?todo }",
        // The prover cannot decide this one.
        "fn tag(x: str, n: u64) -> u64 ensures |r| { r == x.len() } { ?todo }",
    ] {
        let src = format!("module m\n{other}\n{hole}\nfn main() -> u64 {{ 1 }}\n");
        let rep = auto_fix_source(&src).unwrap();
        assert_eq!(rep.fixed_source, src, "{:?}", rep.applied_fixes);
        assert!(!rep.fully_proven, "{src}");
        let bin = std::env::temp_dir().join(format!("axiom_hole_{}", std::process::id()));
        let shipped = ship_project(&src, &bin, 100, true);
        assert!(!shipped.is_ok_and(|rep| rep.shipped), "{src}");
        assert!(!bin.exists(), "{src}");
    }
    let src = format!(
        "module m\n{other}\nfn price(cents: u64, qty: u64) -> u64
    requires {{ cents < 100, qty < 100 }}
    ensures |r| {{ r == cents * qty }}
{{ ?todo }}\n"
    );
    let rep = auto_fix_source(&src).unwrap();
    assert!(rep.fully_proven, "{}", rep.fixed_source);
    assert_eq!(rep.fixed_source, src.replace("?todo", "cents * qty"));
}

#[test]
fn autofix_keeps_only_the_changes_that_repair_something() {
    // No guard and no precondition can prove `r == 7`, so `f1` needs only its missing error. The
    // repair of `f2` makes the program better in the same round.
    let src = "module m
fn f1(a: u64, b: u64) -> u64 ensures |r| { r == 7 } { if a == 1 { fail Boom(\"no\"); } a + b }
fn f2(x: u64, y: u64) -> u64 ensures |r| { r <= x } { x / y }
";
    let rep = auto_fix_source(src).unwrap();
    let fixed = src
        .replace("{ r == 7 } {", "{ r == 7 }\n    fails { Boom }\n{")
        .replace("{ r <= x } {", "{ r <= x }\n    requires { y != 0 }\n{");
    assert_eq!(rep.fixed_source, fixed, "{:?}", rep.applied_fixes);
    assert_eq!(rep.applied_fixes.len(), 2, "{:?}", rep.applied_fixes);
}

#[test]
fn autofix_changes_the_method_and_not_a_function_of_the_same_name() {
    let src = "module m
struct A { x: u64 }
fn go(x: u64) -> u64 { x }
impl A { fn go(self) -> u64 { Console.print(\"x\", self.x); let n = 1; n = n + self.x; n } }
fn set(n: u64) -> u64 { let m = n; m }
";
    // The function can also come last.
    let last = src.replace("fn go(x: u64) -> u64 { x }\n", "") + "fn go(x: u64) -> u64 { x }\n";
    for src in [src, &last] {
        let rep = auto_fix_source(src).unwrap();
        let text = &rep.fixed_source;
        assert!(rep.fully_clean, "{:?}\n{text}", rep.final_check.tier0);
        assert!(text.contains("fn go(x: u64) -> u64 { x }\n"), "{text}");
        assert!(text.contains("fn set(n: u64) -> u64 { let m = n; m }\n"));
        let m = parse_module(text).unwrap();
        let method = m.items.iter().find_map(|item| match item {
            axiom::ast::Item::Impl(im) => Some(&im.methods[0]),
            _ => None,
        });
        assert_eq!(method.unwrap().uses, ["Console"], "{text}");
        assert!(text.contains("let mut n = 1;"), "{text}");
    }
}

#[test]
fn autofix_writes_no_precondition_that_the_caller_cannot_know() {
    for (body, provable) in [
        ("let q = v * 1; let w = q + v; w", false),
        ("if v > 3 { let w = v / 2; w * v } else { v }", false),
        ("(v + a) + b", true),
    ] {
        let src = format!(
            "module m\nfn f(v: u64, a: u64, b: u64) -> u64 ensures |r| {{ r >= 0 }} {{ {body} }}\n"
        );
        let before = acp::analyze_source(&src).unwrap();
        assert!(!before.tier0.has_errors(), "{src}");
        assert_eq!(before.tier1[0].status, VerifyStatus::ProofFailed, "{src}");
        let rep = auto_fix_source(&src).unwrap();
        let after = acp::analyze_source(&rep.fixed_source).unwrap();
        assert!(!after.tier0.has_errors(), "{}", rep.fixed_source);
        if provable {
            assert!(rep.fully_proven, "{}", rep.fixed_source);
        }
    }
}

#[test]
fn autofix_infers_and_z3_proves_loop_invariant_automatically() {
    // 1. Triangular loop (`examples/verification/auto_invariant_loop.ax`) has ZERO manual `invariant { ... }`
    //    annotations and is now proven directly by SMT's built-in accumulator synthesis!
    let tri_src = include_str!("../../examples/verification/auto_invariant_loop.ax");
    let tri_check = acp::analyze_source(tri_src).unwrap();
    assert_eq!(tri_check.tier1[0].status, VerifyStatus::Proven);

    // 2. Higher-order sum-of-squares loop (quadratic body `acc += i * i`) defers to Tier 2,
    //    and `auto_fix_source` generalizes the cubic postcondition into an explicit `invariant { ... }`
    //    and proves it mathematically in Z3!
    let sq_src = r#"module auto_invariant_squares
fn sum_squares(n: u64) -> u64
    requires { n <= 1000 }
    ensures |res| { res * 6 == n * (n + 1) * (2 * n + 1) }
{
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n {
        i += 1;
        acc += i * i;
    }
    acc
}
"#;
    let before = acp::analyze_source(sq_src).unwrap();
    assert_eq!(before.tier1[0].status, VerifyStatus::FallbackSim);

    let rep = auto_fix_source(sq_src).expect("auto_fix loop invariant");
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
    let proven_src = include_str!("../../examples/billing/billing_proven.ax");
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
    let messy_src = include_str!("../../examples/verification/autofix_messy_draft.ax");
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
        fixed.fully_clean && !fixed.fully_proven,
        "expected cross-language AI draft to auto-repair to clean code without a proof, fixes={:?}, diags={:?}",
        fixed.applied_fixes,
        fixed.final_check.tier0.diagnostics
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

    // 3. Zero-Redundancy AI Context Pack on the full `bootstrap/axiomc_self.ax`! Its functions are
    // short, so their signatures and effects are a larger part of the source than in most programs.
    let ws = load_workspace(Path::new("bootstrap/axiomc_self.ax")).expect("load axiomc_self");
    let pack = build_context_pack(&ws.merged);
    assert!(
        pack.compression_ratio >= 4.0,
        "expected >=4x token compression on the self-host compiler, got {:.2}x ({} -> {})",
        pack.compression_ratio,
        pack.raw_tokens,
        pack.pack_tokens
    );
    assert!(pack.skeleton.contains("fn fn_lookup"));
    assert!(pack.skeleton.contains("table SymTab"));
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
    let buggy_src = include_str!("../../examples/billing/billing_buggy_overflow.ax");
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
    acc := uint64(0)
    for i := uint64(0); i < n; i++ {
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
    let tmp_dir = temp_path("axiom_v15_pkg_sandbox_test");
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
fn v16_z3_semantic_diff_verify_equivalence_and_spec_driven_synth() {
    // Check both transformations under their declared bounds, including n == 0.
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
    if n == 0 { 0 } else { (n * (n - 1)) / 2 }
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

fn fuzz(source: &str, exit: i32) -> serde_json::Value {
    let (out, _) = support::cli(source, &["fuzz", "--iters", "2000", "--json"], exit);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn fuzz_passes_only_what_it_ran() {
    let none = "no generated input satisfied `requires`";
    let callback = "cannot make inputs of type fn(u64) -> u64";
    for (function, exit, status, reason) in [
        (
            "f(x: u64) -> u64 requires { x % 2 == 0 } ensures |r| { r == x } { x }",
            0,
            "PASSED",
            None,
        ),
        (
            "f(x: u64) -> u64 requires { x > 5, x < 3 } ensures |r| { r == x } { x }",
            3,
            "INCONCLUSIVE",
            Some(none),
        ),
        (
            "f(g: fn(u64) -> u64) -> u64 ensures |r| { r == 1 } { 1 }",
            3,
            "INCONCLUSIVE",
            Some(callback),
        ),
        // Wrong for inputs that are far from every number in the text, and for negative ones.
        (
            "f(x: u64) -> u64 requires { x > 5000000, x < 6000000 } ensures |r| { r == x }
             { if x % 1000 > 1 && x % 1000 < 999 { 0 } else { x } }",
            2,
            "FAILED",
            None,
        ),
        (
            "f(x: i64) -> i64 ensures |r| { r >= 0 } { x }",
            2,
            "FAILED",
            None,
        ),
    ] {
        let report = fuzz(&format!("module counts\nfn {function}"), exit);
        assert_eq!(report["all_passed"], exit == 0, "{function}");
        let f = &report["functions"][0];
        assert_eq!(f["status"], status, "{function}");
        assert_eq!(f["reason"].as_str(), reason, "{function}");
        let (executed, tried) = (f["executed"].as_u64(), f["iterations_run"].as_u64());
        match status {
            "PASSED" => assert!(Some(0) < executed && executed < tried, "{f}"),
            "INCONCLUSIVE" => assert_eq!(executed, Some(0), "{f}"),
            _ => {}
        }
    }

    let source = "module names
        fn plain(x: u64) -> u64 { x }
        fn same<T>(x: T) -> T { x }";
    let report = fuzz(source, 3);
    assert_eq!(report["all_passed"], false);
    assert_eq!(report["functions"], serde_json::json!([]));
    for (name, error) in [
        ("plian", "no function `plian`"),
        ("same", "`same` is generic"),
    ] {
        let (_, err) = support::cli(source, &["fuzz", "--fn", name], 1);
        assert!(err.contains(error), "{err}");
    }
}

#[test]
fn fuzz_calls_a_function_with_values_of_its_parameter_types() {
    let types = "module typed
        type Port = u64 where self >= 1 && self <= 65535;
        struct Host { port: Port }
        enum Link { Up { port: Port }, Down }";
    let proven = format!(
        "{types}
        fn field(x: Host) -> u64 ensures |r| {{ r == x.port }} {{ x.port }}
        fn vector(x: Vec<u64>) -> u64 ensures |r| {{ r == x.len() }} {{ x.len() }}
        fn main() -> u64 {{ field(new Host {{ port: 4 }}) }}"
    );
    support::cli(&proven, &["verify-loop"], 0);
    support::cli(&proven, &["ship", "-o", "./prog"], 0);
    let text = "fn text(x: str) -> u64 ensures |r| { r == Str.len(x) } { Str.len(x) }";
    let report = fuzz(&format!("{proven}\n{text}"), 0);
    assert_eq!(report["all_passed"], true);
    assert_eq!(report["functions"].as_array().unwrap().len(), 3);

    for (param, body, simplest) in [
        ("Host", "x.port", "Host { port: 1 }"),
        (
            "Link",
            "match x { Link.Up as u => u.port, Link.Down => 0 }",
            "Link.Up { port: 1 }",
        ),
        (
            "Option<Port>",
            "match x { Some(p) => p, None => 0 }",
            "Option<Port>.Some { value: 1 }",
        ),
        ("Vec<Port>", "x.len()", "[1]"),
        (
            "Map<bool, Port>",
            "if x.has(true) { x.get(true) } else { 0 }",
            "{true: 1}",
        ),
    ] {
        let source =
            format!("{types}\nfn zero(x: {param}) -> u64 ensures |r| {{ r == 0 }} {{ {body} }}\n");
        let finding = &fuzz(&source, 2)["functions"][0]["finding"];
        assert_eq!(finding["fault"], "ensures violated: (r == 0)", "{param}");
        assert_eq!(finding["shrunk_inputs"]["x"], simplest, "{param}");
        let test = finding["regression_test"].as_str().unwrap();
        let checked = acp::analyze_source(&format!("{source}{test}")).unwrap();
        assert!(!checked.tier0.has_errors(), "{test}");
    }

    let negative = "module typed\nfn f(x: f64) -> bool ensures |r| { r } { !(x < 0.0) }";
    let finding = &fuzz(negative, 2)["functions"][0]["finding"];
    assert_eq!(finding["fault"], "ensures violated: r");
}

#[test]
fn fuzz_ends_when_a_function_does_not() {
    // Each case that does not end costs a whole step budget, so each function has its own command.
    for (function, iterations) in [
        (
            "number(x: u64) -> u64 ensures |r| { r == x } { if x == 42 { while true {} } x }",
            "20",
        ),
        (
            "flag(b: bool) -> bool ensures |r| { r } { if b { while true {} } true }",
            "2000",
        ),
    ] {
        let source = format!("module hang\nfn {function}\n");
        let args = ["fuzz", "--iters", iterations, "--json"];
        let (out, _) = support::cli(&source, &args, 3);
        let report: serde_json::Value = serde_json::from_str(&out).unwrap();
        let f = &report["functions"][0];
        assert_eq!(f["status"], "INCONCLUSIVE", "{f}");
        let reason = "the step budget of the interpreter ran out";
        assert_eq!(f["reason"], reason, "{f}");
    }
}

#[test]
fn fuzz_simplifies_an_index_and_the_length_that_it_exceeds() {
    let source = "module index
        fn f(v: Vec<u64>, n: u64) -> u64 requires { v.len() > 0 && n > 50 } ensures |r| { r == 0 } {
            v.get(n)
        }";
    let finding = &fuzz(source, 2)["functions"][0]["finding"];
    let simplest = serde_json::json!({ "v": "[0]", "n": "51" });
    assert_eq!(finding["shrunk_inputs"], simplest);
    let fault = finding["fault"].as_str().unwrap();
    assert!(fault.contains("index 51 out of bounds (len=1)"), "{fault}");
}

#[test]
fn a_regression_test_of_fuzz_makes_the_rows_that_fail() {
    let source = "module rows
        table Rows { a: u64, b: bool }
        fn f(x: u64) -> u64 uses { Rows } ensures |r| { r < 1 } { Rows.len() }";
    let report = fuzz(source, 2);
    let finding = &report["functions"][0]["finding"];
    let test = finding["regression_test"].as_str().unwrap();
    assert!(test.contains("Rows.insert("), "{test}");
    let program = format!("{source}\n{test}");
    let checked = acp::analyze_source(&program).unwrap();
    assert!(!checked.tier0.has_errors(), "{test}");

    let module = parse_module(&program).unwrap();
    let mut tests = module.items.iter().filter_map(|item| match item {
        axiom::ast::Item::Test(test) => Some(test),
        _ => None,
    });
    let run = Interpreter::new(&module, 1).run_test(tests.next().unwrap());
    let fault = run.unwrap_err().display();
    assert!(fault.contains("ensures violated: (r < 1)"), "{fault}");
}

#[test]
fn a_function_ships_only_with_a_proof_or_a_run() {
    let rare = "requires { x % 1000000007 == 777777777, x > 9000000000000 }";
    for (params, requires) in [("g: fn(u64) -> u64", ""), ("x: u64", rare)] {
        // A function that always fails leaves nothing to prove.
        for (fails, body, exit) in [("", "1", 0), ("fails { No }", r#"fail No("no"); 1"#, 2)] {
            let source = format!(
                "module evidence
                 fn f({params}) -> u64 {fails} {requires} ensures |r| {{ r == 1 }} {{ {body} }}
                 fn main() -> u64 {{ 0 }}"
            );
            assert_eq!(fuzz(&source, 3)["functions"][0]["executed"], 0);
            support::cli(&source, &["verify-loop"], exit);
            let (out, err) = support::cli(&source, &["ship", "-o", "./prog"], exit);
            let refused = "neither the prover nor the fuzzer could check: f";
            assert_eq!((out + &err).contains(refused), exit != 0, "{source}");
        }
    }
}

#[test]
fn a_failed_test_shows_what_it_printed() {
    let source = "module tests
        test bad { Console.print(\"value\", 41); assert_eq(41, 42); }
        test good { Console.print(\"quiet\"); assert_eq(1, 1); }";
    let (out, _) = support::cli(source, &["test"], 1);
    let lines: Vec<_> = out.lines().collect();
    let failed = lines.iter().position(|line| line.contains("FAILED"));
    assert_eq!(lines[failed.unwrap() + 1].trim(), "value 41", "{out}");
    assert!(!out.contains("quiet"), "{out}");
}

#[test]
fn a_huge_allocation_does_not_stop_the_next_test() {
    let (max, many) = ("18446744073709551615", "4000000000000000000");
    let map = "let mut m = Map<u64, u64>.new();";
    for (body, result) in [
        (
            format!("Range.new(0, {many}).map(|x| x & 1).sum()"),
            "INCONCLUSIVE",
        ),
        (
            format!("let v = Vec.with_capacity({max}); v.len()"),
            "Vec capacity overflow",
        ),
        (
            format!("let mut v = [1]; v.reserve({max}); v.len()"),
            "Vec capacity overflow",
        ),
        (
            format!("{map} m.reserve({max}); m.len()"),
            "Map allocation failed or capacity exceeded",
        ),
        (
            format!("T.reserve({max}); T.len()"),
            "table capacity exceeded",
        ),
        (
            format!("T.fill_seq({many}, 1); T.len()"),
            "table capacity exceeded",
        ),
    ] {
        let source = format!(
            "module tests
             table T {{ a: u64 }}
             fn make() -> u64 uses {{ T }} {{ {body} }}
             test huge {{ assert_eq(make(), 1); }}
             test next {{ assert_eq(1, 1); }}"
        );
        let (out, err) = support::cli(&source, &["test"], 1);
        let line = |name: &str| out.lines().find(|line| line.contains(name));
        assert!(
            line("\"huge\"").is_some_and(|line| line.contains(result)),
            "{body}\n{out}{err}"
        );
        assert!(
            line("\"next\"").is_some_and(|line| line.contains("... ok")),
            "{body}\n{out}{err}"
        );
    }
}

#[test]
fn v17_zero_trust_c_bindgen_and_ai_native_lsp_v2_perf_codelens_synth() {
    // 1. Zero-Trust C Header Bindgen (`axiom bindgen`)
    let c_hdr = r#"
// Minimal SQLite / C math header
#include <stdint.h>
#include <stddef.h>
typedef struct sqlite3 sqlite3;
int sqlite3_open(const char *filename, void **ppDb);
double fast_hypot(double a, double b);
uint64_t crc64_update(uint64_t acc, const void *buf, size_t len);
void cleanup_ctx(void *ctx);
"#;
    let bg = bindgen_c_header(c_hdr, "c_interop").unwrap();
    assert!(
        bg.tier0_verified && bg.functions_bound == 4,
        "expected 4 valid Tier-0 verified extern fns: {:?}\n{}",
        bg.functions,
        bg.axiom_source
    );
    assert!(
        bg.axiom_source
            .contains("extern fn sqlite3_open(filename: str, ppDb: u64) -> i32")
    );
    assert!(
        bg.axiom_source
            .contains("extern fn fast_hypot(a: f64, b: f64) -> f64")
    );
    assert!(
        bg.axiom_source
            .contains("extern fn crc64_update(acc: u64, buf: u64, len: u64) -> u64")
    );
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
fn v30_compiler_emitted_executable_auto_patches_single_round_repair() {
    // 3 simultaneous Tier 0 ownership/mutability bugs that an AI agent commonly writes:
    let broken = r#"module v30_broken_ownership

fn pass_through(v: Vec<u64>) -> Vec<u64> {
    v
}

fn send_batch() -> u64 uses { Task } {
    let ch = Channel<Vec<u64>>.new();
    let batch = Vec.new();
    batch.push(42);
    ch.send(batch);
    let out = ch.recv();
    let out2 = pass_through(take out);
    out2.wrapping_sum()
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
fn auto_patches_change_the_place_of_their_diagnostic_or_nothing() {
    let say = "fn say(x: u64) -> u64 uses { Console } { Console.print(\"x\", x); x }";
    let grow = "fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }";
    let mut faults = Vec::new();
    // Each program has one error. The repaired one has to have the last two texts of the line.
    for (src, repaired, untouched) in [
        (
            format!("{say}\nfn ping(x: u64) -> u64 {{ say(x) }}\nfn other() -> u64 uses {{ Rand }} {{ 7 }}"),
            "Console }",
            "fn other() -> u64 uses { Rand } { 7 }",
        ),
        (
            format!("{say}\nfn ping(x: u64) -> u64\n    requires {{ x < 5 }}\n{{\n    let a = x;\n    say(a)\n}}"),
            "Console }",
            "    requires { x < 5 }\n",
        ),
        (
            format!("{grow}\nfn main() -> u64 {{\n    let mut v = [1];\n    let value = grow(v);\n    value\n}}"),
            "let value = grow(mut v);",
            "    let mut v = [1];\n",
        ),
        (
            format!("{grow}\nfn main() -> u64 uses {{ Console }} {{\n    let mut v = [1];\n    Console.print(\"level\", grow(v)); // v\n    v.len()\n}}"),
            "Console.print(\"level\", grow(mut v)); // v\n",
            "    v.len()\n",
        ),
        (
            "fn f(x: u64) -> u64\n    requires { x < 5 }\n{\n    // let n\n    let n = x;\n    n = n + 1;\n    n\n}".to_string(),
            "    let mut n = x;\n",
            "    // let n\n",
        ),
    ] {
        let src = format!("module r\n{src}\n");
        let errors = |src: &str| acp::analyze_source(src).map(|r| r.tier0.diagnostics.len());
        assert_eq!(errors(&src), Ok(1), "{src}");
        let rep = axiom::superopt::apply_diagnostic_patches(&src).unwrap();
        let text = &rep.patched_source;
        if errors(text) != Ok(0) || !text.contains(repaired) || !text.contains(untouched) {
            faults.push(format!("{:?}\n{text}", rep.applied_patches));
        }
    }
    // With `mut n`, the caller would have to change too. Whatever the tool does, the report is true.
    let src = "module r
fn bump(n: u64) -> u64 { let m = n; m }
fn f(n: u64) -> u64 { n = n + 1; n }
fn main() -> u64 { let n = 4; f(n) + n }
";
    let rep = axiom::superopt::apply_diagnostic_patches(src).unwrap();
    let errors = acp::analyze_source(&rep.patched_source).unwrap();
    let errors = errors.tier0.diagnostics.len();
    if rep.clean != (errors == 0)
        || rep.remaining_errors != errors
        || errors == rep.original_errors && !rep.applied_patches.is_empty()
    {
        faults.push(format!("{errors} errors, {rep:?}"));
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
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
fn direction_a3_init_nested_imports_aliases_and_package_deps() {
    let base = std::env::temp_dir().join(format!(
        "axiom_a3_pkg_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let app_dir = base.join("demo_app");
    let dep_dir = base.join("math_dep");

    // 1. `axiom init <dir> --name demo_app` scaffolds a runnable, testable package!
    let init = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["init", app_dir.to_str().unwrap(), "--name", "demo_app"])
        .output()
        .expect("run axiom init");
    assert!(
        init.status.success(),
        "axiom init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(app_dir.join("axiom.toml").is_file());
    assert!(app_dir.join("src/main.ax").is_file());
    assert!(app_dir.join("src/util.ax").is_file());

    // Run `axiom check`, `axiom test`, and `axiom run <pkg_dir> --jit` directly on the package directory!
    let app_str = app_dir.to_str().unwrap();
    for args in [
        vec!["check", app_str],
        vec!["test", app_str],
        vec!["run", app_str, "--jit"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args(&args)
            .output()
            .expect("run axiom on package dir");
        assert!(
            out.status.success(),
            "axiom {:?} failed:\nstdout: {}\nstderr: {}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. Add a dependency package `math_dep` with nested submodule `src/math/ops.ax`
    //    and nested local submodule `src/nested/helper.ax`, using BOTH aliased and multi-segment imports!
    std::fs::create_dir_all(dep_dir.join("src/math")).unwrap();
    std::fs::write(
        dep_dir.join("axiom.toml"),
        "[package]\nname = \"math_dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        dep_dir.join("src/math/ops.ax"),
        r#"module ops

priv fn secret_bias() -> u64 {
    999
}

pub fn scale(x: u64) -> u64 {
    x * 3 + 1
}
"#,
    )
    .unwrap();

    std::fs::create_dir_all(app_dir.join("src/nested")).unwrap();
    std::fs::write(
        app_dir.join("axiom.toml"),
        "[package]\nname = \"demo_app\"\nversion = \"0.1.0\"\nentry = \"src/main.ax\"\n\n[dependencies]\nmath_dep = \"../math_dep\"\n",
    )
    .unwrap();
    std::fs::write(
        app_dir.join("src/nested/helper.ax"),
        r#"module helper
import math_dep::math::ops as mo;

pub fn lift(x: u64) -> u64 {
    mo::scale(x) + 10
}
"#,
    )
    .unwrap();
    std::fs::write(
        app_dir.join("src/main.ax"),
        r#"module demo_app
import nested::helper as nh;
import math_dep::math::ops;

fn main() -> u64 {
    nh::lift(4) + math_dep::math::ops::scale(5)
}
"#,
    )
    .unwrap();

    let ws = axiom::workspace::load_workspace(&app_dir).expect("load multi-package workspace");
    assert!(
        ws.files.len() >= 3,
        "expected >=3 loaded files: {:?}",
        ws.files
    );
    let chk = axiom::check::check_module(&ws.merged);
    assert!(
        !chk.has_errors(),
        "nested + dependency workspace check failed: {:?}",
        chk.diagnostics
    );
    let mut interp = Interpreter::new(&ws.merged, 42);
    let expected = interp
        .call_fn("main", &mut [])
        .expect("interp multi-pkg")
        .as_i128()
        .unwrap() as u64;
    // lift(4) = (4*3+1)+10 = 23; scale(5) = 5*3+1 = 16; total = 39
    assert_eq!(expected, 39);
    let jit = jit_run_native(&ws.merged).expect("jit multi-pkg");
    assert_eq!(jit.value, axiom::codegen_arm64::JitValue::U64(39));

    // 3. Private symbol access through an alias MUST fail with PRIVATE_SYMBOL_ACCESS!
    std::fs::write(
        app_dir.join("src/main.ax"),
        r#"module demo_app
import math_dep::math::ops as mo;

fn main() -> u64 {
    mo::secret_bias()
}
"#,
    )
    .unwrap();
    let ws_bad = axiom::workspace::load_workspace(&app_dir).expect("load workspace with priv call");
    let chk_bad = axiom::check::check_module(&ws_bad.merged);
    assert!(
        chk_bad
            .diagnostics
            .iter()
            .any(|d| d.code == "PRIVATE_SYMBOL_ACCESS"),
        "expected PRIVATE_SYMBOL_ACCESS via alias, got: {:?}",
        chk_bad.diagnostics
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn semantic_graph_tracks_nested_deps_fstrings_and_transitive_hashes() {
    let base = r#"module csg_deps
struct Pt { x: u64 }
fn leaf() -> u64 { 1 }
fn mid() -> u64 { leaf() }
fn in_closure(y: u64) -> u64 { y + 1 }
fn in_list() -> u64 { 2 }
fn in_fstr() -> u64 { 3 }
fn in_guard(y: u64) -> bool { y > 0 }
fn in_method() -> u64 { 4 }
impl Pt {
    fn tag(self) -> u64 { in_method() }
}
fn caller(x: u64, pts: Vec<Pt>) -> u64 {
    let cl = |y| in_closure(y);
    let xs = [in_list()];
    let s = f"v={in_fstr()}";
    let m = match x { let y if in_guard(y) => 1, _ => 0 };
    cl(x) + xs.len() + s.len() + m + pts.len() + mid()
}
"#;
    let g = SemanticGraph::build(&parse_module(base).unwrap());
    let deps = &g.nodes["caller"].deps;
    for expected in ["Pt", "in_closure", "in_list", "in_fstr", "in_guard", "mid"] {
        assert!(
            deps.iter().any(|d| d == expected),
            "missing `{expected}` in caller deps: {deps:?}"
        );
    }
    let impl_deps = &g.nodes["impl::Pt"].deps;
    assert!(
        impl_deps.iter().any(|d| d == "in_method"),
        "missing `in_method` in impl::Pt deps: {impl_deps:?}"
    );

    let formatted = base.replace(
        "fn leaf() -> u64 { 1 }",
        "// comment\nfn leaf() -> u64 {\n    1\n}",
    );
    let g_ws = SemanticGraph::build(&parse_module(&formatted).unwrap());
    assert_eq!(g.nodes["caller"].hash, g_ws.nodes["caller"].hash);

    let changed_leaf = base.replace("fn leaf() -> u64 { 1 }", "fn leaf() -> u64 { 2 }");
    let g_leaf = SemanticGraph::build(&parse_module(&changed_leaf).unwrap());
    assert_ne!(g.nodes["caller"].hash, g_leaf.nodes["caller"].hash);

    let plain_fstr = r#"module m
fn f(x: u64) -> str { f"x" }"#;
    let interp_fstr = r#"module m
fn f(x: u64) -> str { f"{x}" }"#;
    let g_plain = SemanticGraph::build(&parse_module(plain_fstr).unwrap());
    let g_interp = SemanticGraph::build(&parse_module(interp_fstr).unwrap());
    assert_ne!(g_plain.nodes["f"].hash, g_interp.nodes["f"].hash);
}

const PYTHON: &str = r#"
def total(n: int) -> int:
    s = 0
    for i in range(1, n):
        s += i
    return s

def url() -> str:
    return "http://x // y"

def main():
    print(total(6))
    print(url())
    print(1 << 4 + 1)
    print(17 // 5)
"#;

const GO: &str = r#"
package m

import "fmt"

func top(a uint64) uint64 {
	return a << 63
}

func sum(n int) int {
	s := 0
	for i := 0; i < n; i++ {
		s = s + i
	}
	return s
}

func div(a int, b int) int {
	return a / b
}

func main() {
	fmt.Println(1 << 2 + 1)
	fmt.Println(top(3))
	fmt.Println(sum(5))
	fmt.Println(div(-7, 2))
	fmt.Println(div(-9223372036854775807 - 1, -1))
}
"#;

const RUST: &str = r#"
fn div(a: i64, b: i64) -> i64 { a / b }
fn rem(a: i64, b: i64) -> i64 { a % b }
fn pick(x: u64) -> u64 {
    let y: u64 = if x > 3 { x * 2 } else { 1 };
    y + 1
}
fn main() {
    let limit: i64 = -5;
    println!("{}", div(-7, 2));
    println!("{}", rem(-7, 2));
    println!("{}", div(7, -2));
    println!("{}", rem(7, -2));
    println!("{}", div(limit, -1));
    println!("{}", rem(limit, -1));
    println!("{}", pick(5));
    println!("{}", pick(3));
    println!("a{{b}} // c");
    println!("{} and {limit}", "x{y");
}
"#;

/// The program that `axiom migrate` prints for `source`.
fn migrated(source: &str, language: &str) -> String {
    let (out, _) = support::cli(source, &["migrate", "--from", language], 0);
    out[out.find("\nmodule ").unwrap()..].to_string()
}

const RUN: &[&[&str]] = &[
    &["run"],
    &["build", "--target", "native", "-o", "./prog", "--run"],
];

#[test]
fn migrate_keeps_the_values_of_the_source() {
    let numbers = format!(
        r#"
fn mixed(a: i64, b: i64, c: i64, d: i64) -> i64 {{ a - b + c - d }}
fn right(a: i64, b: i64, c: i64, d: i64) -> i64 {{ a - (b - c - d) }}
fn sum(x: i64) -> i64 {{ x{} }}
fn main() {{
    let late = -1;
    let decides: i64 = late - 4;
    let wide: i64 = 1 << 31;
    println!("{{}}", decides);
    println!("{{}}", wide);
    println!("{{}}", 5 * 7 - 40);
    println!("{{}}", mixed(10, 4, 1, 2));
    println!("{{}}", right(10, 4, 1, 2));
    println!("{{}}", sum(-2));
}}
"#,
        " + x".repeat(399)
    );
    for (language, source, wanted) in [
        ("rust", &numbers[..], "-5\n2147483648\n-5\n5\n9\n-800\n"),
        ("python", PYTHON, "15\nhttp://x // y\n32\n3\n"),
        (
            "go",
            GO,
            "5\n9223372036854775808\n10\n-3\n-9223372036854775808\n",
        ),
        (
            "rust",
            RUST,
            "-3\n-1\n-3\n1\n5\n0\n11\n2\na{b} // c\nx{y and -5\n",
        ),
    ] {
        let program = migrated(source, language);
        for args in RUN {
            let (out, _) = support::cli(&program, args, 0);
            // The line after the output of the program starts with a bracket.
            assert!(
                format!("\n{out}").contains(&format!("\n{wanted}[")),
                "{language} {args:?}: {out}\n{program}"
            );
        }
    }
}

#[test]
fn migrate_keeps_the_comments_between_the_parameters() {
    let mut faults = Vec::new();
    for (language, source) in [
        (
            "rust",
            "fn f(
    a: u64, // first
    // second
    b: u64,
) -> u64 {
    // inside
    a + b
}
fn g(c: u64 // third
) -> u64 { c }
",
        ),
        (
            "go",
            "package main
func f(
	a uint64, // first
	// second
	b uint64,
) uint64 {
	// inside
	return a + b
}
func g(c uint64, // third
) uint64 { return c }
",
        ),
        (
            "python",
            "def f(
    a: int,  # first
    # second
    b: int,
) -> int:
    # inside
    return a + b
def g(c: int  # third
) -> int:
    return c
",
        ),
    ] {
        let program = migrated(source, language);
        for part in [
            "fn f(a: u64, b: u64) -> u64 {\n    // first\n    // second\n    // inside\n",
            "fn g(c: u64) -> u64 {\n    // third\n",
        ] {
            if !program.contains(part) {
                faults.push(format!("{language}: no {part:?} in\n{program}"));
            }
        }
        if program.matches("//").count() != 4 {
            faults.push(format!("{language}: not each comment once\n{program}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn migrated_rust_stops_where_rust_stops() {
    for op in ["/", "%"] {
        let program = migrated(
            &format!(
                "fn f(a: i64, b: i64) -> i64 {{ a {op} b }}
                 fn main() -> i64 {{ f(-9223372036854775807 - 1, -1) }}"
            ),
            "rust",
        );
        for (args, exit) in RUN.iter().zip([1, 101]) {
            let (out, err) = support::cli(&program, args, exit);
            assert!(
                format!("{out}{err}").contains("overflow"),
                "{op} {args:?}: {out}{err}"
            );
        }
    }
}

#[test]
fn migrate_refuses_what_has_no_exact_form() {
    let step = "a range with a step has no exact form";
    let end = "the end of the loop can change while it runs";
    for (language, reason, source) in [
        (
            "python",
            &format!("line 3: {step}")[..],
            "def main() -> int:\n    s = 0\n    for i in range(0, 10, 3):\n        s += i\n    return s\n",
        ),
        (
            "python",
            &format!("line 3: {step}"),
            "def main() -> int:\n    s = 0\n    for i in range(5, 0, -1):\n        s += i\n    return s\n",
        ),
        (
            "python",
            "line 2: ",
            "def g(a: int, b: int) -> int:\n    return a / b\n",
        ),
        (
            "python",
            "line 2: ",
            "def main() -> int:\n    return 1 << 64 >> 60\n",
        ),
        (
            "go",
            "line 3: ",
            "package m\nfunc f(a uint64, n uint64) uint64 {\n\treturn a << n\n}\n",
        ),
        (
            "go",
            "line 2: ",
            "package m\nfunc f(a uint8) uint8 {\n\treturn a << 4\n}\n",
        ),
        (
            "go",
            "line 2: ",
            "package m\nfunc f(a uint32) uint32 {\n\treturn a * 2\n}\n",
        ),
        (
            "go",
            &format!("line 4: {end}"),
            "package m\nfunc f() int {\n\ts := 0\n\tfor i := 0; i < 20-i; i++ {\n\t\ts = s + i\n\t}\n\treturn s\n}\n",
        ),
        (
            "go",
            end,
            "package m\nfunc f() int {\n\tn := 5\n\tfor i := 0; i < n; i++ {\n\t\tn = 3\n\t}\n\treturn n\n}\n",
        ),
        ("rust", "line 1: ", "pub fn f(a: u32) -> u32 { a << 4 }\n"),
        ("rust", "line 1: ", "pub fn f(a: i32) -> i32 { a * 3 }\n"),
        (
            "rust",
            "line 1: only functions",
            "const LIMIT: u64 = 5;\nfn f() -> u64 { LIMIT }\n",
        ),
        (
            "rust",
            "line 2: ",
            "fn main() {\n    let x = 5;\n    println!(\"{}\", x);\n}\n",
        ),
        // Rust computes all of these in an i32.
        (
            "rust",
            "line 2: ",
            "fn f(n: i64) {\n    let mut x = -1;\n    for _i in 0..n { x = x * 2; }\n    println!(\"{}\", x);\n}\nfn main() { f(40); }\n",
        ),
        (
            "rust",
            "line 2: ",
            "fn f(n: i64) {\n    let mut x = 1;\n    for _i in 0..n { x = -x * 2; }\n    println!(\"{}\", x);\n}\nfn main() { f(40); }\n",
        ),
        (
            "rust",
            "line 2: ",
            "fn main() {\n    println!(\"{}\", 1 << 31);\n}\n",
        ),
        (
            "rust",
            "line 2: ",
            "fn main() {\n    if (1 << 31) > 0 { println!(\"more\"); } else { println!(\"less\"); }\n}\n",
        ),
    ] {
        let (out, err) = support::cli(source, &["migrate", "--from", language], 1);
        assert!(out.is_empty(), "{source}: {out}");
        assert!(err.contains(reason), "{source}: {err}");
    }
}

#[test]
fn migrate_ends_on_a_program_that_stops_anywhere() {
    let (done, ended) = std::sync::mpsc::channel();
    let sources = [
        ("rust", "fn f() { a,"),
        ("python", PYTHON),
        ("go", GO),
        ("rust", RUST),
    ];
    for (language, source) in sources {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut refused = 0;
            for end in 0..=source.len() {
                for tail in ["", ",", "\"", "\");", "}", "/*"] {
                    let text = format!("{}{tail}", &source[..end]);
                    refused += usize::from(migrate_to_axiom(&text, language).is_err());
                }
            }
            done.send((source, refused)).unwrap();
        });
    }
    for _ in sources {
        let limit = std::time::Duration::from_secs(60);
        let (source, refused) = ended.recv_timeout(limit).expect("migrate ends");
        assert!(refused > source.len(), "{refused}: {source}");
    }
}

#[test]
fn migrate_gives_a_program_or_a_reason_for_deep_input() {
    let root = std::env::temp_dir().join(format!("axiom-deep-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut faults = Vec::new();
    for levels in [200, 5000] {
        let choices: String = (1..levels)
            .map(|n| format!("else if x == {n} {{ {n} }} "))
            .collect();
        for (name, value, source) in [
            (
                "sum",
                levels,
                format!(
                    "fn f(x: u64) -> u64 {{ x{} }}\nfn main() -> u64 {{ f(1) }}\n",
                    " + x".repeat(levels - 1)
                ),
            ),
            (
                "brackets",
                1,
                format!(
                    "fn f(x: u64) -> u64 {{ {}x{} }}\nfn main() -> u64 {{ f(1) }}\n",
                    "(".repeat(levels),
                    ")".repeat(levels)
                ),
            ),
            (
                "not",
                1,
                format!(
                    "fn f(x: bool) -> bool {{ {}x }}\nfn main() -> u64 {{ if f(true) {{ 1 }} else {{ 0 }} }}\n",
                    "!".repeat(levels)
                ),
            ),
            (
                "calls",
                1,
                format!(
                    "fn f(x: u64) -> u64 {{ x }}\nfn main() -> u64 {{ {}1{} }}\n",
                    "f(".repeat(levels),
                    ")".repeat(levels)
                ),
            ),
            (
                "if",
                1,
                format!(
                    "fn f(x: u64) -> u64 {{ let mut s: u64 = 0; {}s = 1;{} s }}\nfn main() -> u64 {{ f(1) }}\n",
                    "if x > 0 { ".repeat(levels),
                    " }".repeat(levels)
                ),
            ),
            (
                "else if",
                levels - 1,
                format!(
                    "fn f(x: u64) -> u64 {{ if x == 0 {{ 0 }} {choices}else {{ 0 }} }}\nfn main() -> u64 {{ f({}) }}\n",
                    levels - 1
                ),
            ),
        ] {
            std::fs::write(root.join("deep.rs"), source).unwrap();
            let run = |args: &[&str]| {
                let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
                command.current_dir(&root).args(args).output().unwrap()
            };
            let translated = run(&["migrate", "deep.rs"]);
            let out = String::from_utf8_lossy(&translated.stdout).into_owned();
            let err = String::from_utf8_lossy(&translated.stderr).into_owned();
            let right = match translated.status.code() {
                Some(0) => {
                    let program = &out[out.find("\nmodule ").unwrap()..];
                    std::fs::write(root.join("deep.ax"), program).unwrap();
                    let ran = run(&["run", "deep.ax"]);
                    let shown = String::from_utf8_lossy(&ran.stdout).into_owned();
                    ran.status.success() && shown.trim_end().ends_with(&format!(" {value}"))
                }
                Some(1) => out.is_empty() && err.contains("migrate error: line "),
                _ => false,
            };
            if !right {
                let err: String = err.chars().take(200).collect();
                faults.push(format!("{levels} × {name}: {}{err}", translated.status));
            }
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(faults.is_empty(), "{faults:#?}");
}

/// The module `t` that `axiom bindgen` writes for `header`. It passes `axiom check`.
fn bound(header: &str) -> String {
    let (out, _) = support::cli(header, &["bindgen", "--module", "t"], 0);
    let module = out[out.find("module t\n").unwrap()..].to_string();
    support::cli(&module, &["check"], 0);
    module
}

/// Every one of `wanted` is a line of `module`.
fn has_lines(module: &str, wanted: &[&str]) {
    let lines: BTreeSet<&str> = module.lines().map(str::trim).collect();
    let missing: Vec<&&str> = wanted
        .iter()
        .filter(|line| !lines.contains(*line))
        .collect();
    assert!(missing.is_empty(), "missing: {missing:#?}\n{module}");
}

#[test]
fn bindgen_gives_a_constant_the_value_that_c_gives_it() {
    let module = bound(
        r#"
#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 199901L
#define PICK 7
#else
#define PICK 8
#endif
#if 0
#define DEAD 7
#endif
#ifdef NEVER_DEFINED
#define SEP 92
#else
#define SEP 47
#endif
#define GONE 3
#undef GONE
#define MODE 0755
#define BASE 40
#define NEXT (BASE + 2)
#define ALIAS NEXT
#define SHIFTED (1 << 4 | 3)
#define NEGATIVE (-5)
#define ONES (~0u)
#define BIG 18446744073709551615ULL
#define LETTER 'A'
#define NAME "hi"
#define HALF 1.5
enum color { RED, GREEN = 1 << 3, BLUE, SAME = GREEN, CHAR = 'x', OCTAL = 010 };
enum { WORD = sizeof(int) * 2, AFTER };
int ok(void);
"#,
    );
    has_lines(
        &module,
        &[
            "pub fn PICK() -> u64 { 7 }",
            "pub fn SEP() -> u64 { 47 }",
            "pub fn MODE() -> u64 { 493 }",
            "pub fn BASE() -> u64 { 40 }",
            "pub fn NEXT() -> u64 { 42 }",
            "pub fn ALIAS() -> u64 { 42 }",
            "pub fn SHIFTED() -> u64 { 19 }",
            "pub fn NEGATIVE() -> i64 { -5 }",
            "pub fn ONES() -> u64 { 4294967295 }",
            "pub fn BIG() -> u64 { 18446744073709551615 }",
            "pub fn LETTER() -> u64 { 65 }",
            "pub fn RED() -> u64 { 0 }",
            "pub fn GREEN() -> u64 { 8 }",
            "pub fn BLUE() -> u64 { 9 }",
            "pub fn SAME() -> u64 { 8 }",
            "pub fn CHAR() -> u64 { 120 }",
            "pub fn OCTAL() -> u64 { 8 }",
            "pub fn WORD() -> u64 { 8 }",
            "pub fn AFTER() -> u64 { 9 }",
            "// Not bound: NAME: its value is not an integer constant",
            "// Not bound: HALF: its value is not an integer constant",
        ],
    );
    for absent in ["DEAD", "GONE"] {
        assert!(!module.contains(absent), "{absent}: {module}");
    }
}

#[test]
fn bindgen_binds_only_a_function_with_an_exact_type() {
    let module = bound(
        r#"
#include <stdarg.h>
typedef struct { int quot; int rem; } div_x;
typedef struct { unsigned flags : 3; int z; } bits;
struct pt { int x, y; };
int plain(int a, unsigned int b, unsigned short c, unsigned char d, long e, float f);
int ptr_pt(struct pt *p);
void notify(void);
div_x by_value(int n);
int takes_pt(int n, struct pt p);
bits make_bits(void);
long double wide(long double x);
int many(const char *fmt, ...);
int listed(const char *fmt, va_list ap);
"#,
    );
    let expected_functions = [
        "pub extern fn plain(a: i32, b: u32, c: u16, d: u8, e: i64, f: f32) -> i32;",
        "pub extern fn ptr_pt(p: Ptr) -> i32;",
        "pub extern fn notify();",
    ];
    has_lines(&module, &expected_functions);
    has_lines(
        &module,
        &[
            "x: i32,",
            "y: i32,",
            "// Not bound: bits: `flags` is a bit field",
            "// Not bound: by_value: result: `struct div_x` is passed by value",
            "// Not bound: takes_pt: parameter 2: `struct pt` is passed by value",
            "// Not bound: make_bits: result: `struct bits` is passed by value",
            "// Not bound: wide: parameter 1: Axiom has no type like `long double`",
            "// Not bound: many: it takes any number of arguments",
            "// Not bound: listed: parameter 2: it is a list of any number of arguments",
        ],
    );
    assert_eq!(
        module.matches("extern fn").count(),
        expected_functions.len(),
        "{module}"
    );
}

#[test]
fn a_macro_cannot_put_text_into_the_module() {
    let module = bound(
        "#define INJECT 1); } fn evil() -> u64 { 666 }
#define OPEN (1
#define SEMI 1; int evil = 2
#define CLOSE }; enum { evil = 9
#define GOOD 4
int ok(void);
",
    );
    has_lines(
        &module,
        &[
            "pub fn GOOD() -> u64 { 4 }",
            "// Not bound: INJECT: its value is not an integer constant",
            "// Not bound: OPEN: its value is not an integer constant",
            "// Not bound: SEMI: its value is not an integer constant",
            "// Not bound: CLOSE: its value is not an integer constant",
            "pub extern fn ok() -> i32;",
        ],
    );
    assert!(!module.contains("evil"), "{module}");
}

#[test]
fn bindgen_gives_each_thing_its_own_name() {
    let module = bound(
        "#define DbT 5
typedef struct db db_t;
db_t *db_open(int n);
void db_close(db_t *p);
int db_get(db_t *p, int key);
int words(int match, int type, int fn, int self, int a);
int twice(int match, int arg0, int);
int match(int x);
int type(int x);
",
    );
    has_lines(
        &module,
        &[
            "pub fn DbT() -> u64 { 5 }",
            "pub struct DbT2 {",
            "impl Drop for DbT2 {",
            "pub extern fn words(arg0: i32, arg1: i32, arg2: i32, arg3: i32, a: i32) -> i32;",
            "pub extern fn twice(arg0: i32, arg0_: i32, arg2: i32) -> i32;",
            "// Not bound: match: its name is a word of the language",
            "// Not bound: type: its name is a word of the language",
        ],
    );
}

#[test]
fn bindgen_refuses_a_wrong_header_and_a_wrong_module_name() {
    for header in ["int f(int x;\n", "int f(missing_t x);\n"] {
        let (out, err) = support::cli(header, &["bindgen", "--module", "t"], 1);
        assert!(out.is_empty(), "{header}: {out}");
        assert!(err.contains("the header is not valid C"), "{header}: {err}");
    }
    let header = "int f(int x);\n";
    for name in ["match", "a b", "x; fn y", "1a", "a-b", "u64"] {
        let (out, err) = support::cli(header, &["bindgen", "--module", name], 1);
        assert!(out.is_empty(), "{name:?}: {out}");
        assert!(err.starts_with("bindgen error: "), "{name:?}: {err}");
    }
    bound(header);
}

#[test]
fn the_repo_map_shows_what_a_program_declares() {
    let plain = "pure module a
import std_math;
pub type Small=u64 where self<10;
priv struct Point{x:u64,y:i64}
struct Pair<A,B>{a:A,b:B}
pub enum Shape{Dot,Circle{r:u64}}
typestate Door{Open{key:u64},Closed}
effect Mail{fn send(to:str,n:u64)->bool;}
trait Area{fn area(self)->u64;}
durable table Users{owner:u64,name:str}
extern fn labs(n:i64)->i64;
";
    let source = format!(
        "{plain}impl Area for Point{{fn area(self)->u64{{self.x}}}}
impl Point{{pub fn twice(self)->u64{{self.x*2}} priv fn half(self)->u64{{self.x/2}}}}
pub fn boom(x:Small)->u64 requires{{x>0}} ensures|r|{{r>0}} fails{{Boom}} uses{{Console}}{{x}}
fn caller(p:Point)->u64{{p.twice()}}
"
    );
    let map = |source: &str| {
        let index = axiom::superopt::build_source_spec_index(source).unwrap();
        let (_, map) = index.index_markdown.split_once("```axiom\n").unwrap();
        map.split("```").next().unwrap().to_string()
    };
    let shown = map(&source);
    has_lines(
        &shown,
        &[
            "pub type Small = u64 where (self < 10);",
            "priv struct Point { x: u64, y: i64, }",
            "struct Pair<A, B> { a: A, b: B, }",
            "pub enum Shape { Dot, Circle { r: u64 }, }",
            "typestate Door { Open { key: u64 }, Closed, }",
            "effect Mail { fn send(to: str, n: u64) -> bool; }",
            "trait Area { fn area(self) -> u64; }",
            "impl Area for Point { fn area(self) -> u64; }",
            "impl Point { fn twice(self) -> u64; priv fn half(self) -> u64; }",
            "durable table Users { owner: u64, name: str, }",
        ],
    );
    let boom = "pub fn boom(x: Small) -> u64 uses { Console } fails { Boom } requires { (x > 0) } ensures |r| { (r > 0) } // #";
    assert!(shown.contains(boom), "{shown}");
    assert!(
        shown.contains("\nfn caller(p: Point) -> u64 // #"),
        "{shown}"
    );

    // Without bodies the map is the program, as `axiom fmt` prints it.
    let (formatted, _) = support::cli(plain, &["fmt"], 0);
    let canonical = |text: &str| fmt::format_module(&parse_module(text).unwrap());
    assert_eq!(canonical(&map(plain)), canonical(&formatted));
}

#[test]
fn a_file_that_is_not_in_the_map_is_listed_with_the_reason() {
    let root = std::env::temp_dir().join(format!("axiom-map-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("good.ax"), "module good\nfn f() -> u64 { 1 }\n").unwrap();
    std::fs::write(root.join("bad.ax"), "module bad\nfn f( { }\n").unwrap();
    std::fs::write(root.join("sub/bytes.ax"), b"module bytes\n// \xff\n").unwrap();
    let index = axiom::superopt::build_repo_spec_index(&root).unwrap();
    let json = axiom::superopt::render_repo_spec_json(&index);
    let pack = build_workspace_context_pack(&root, None, 1).unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let map = &index.index_markdown;
    assert!(map.contains("fn f() -> u64"), "{map}");
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut listed = BTreeMap::new();
    for file in json["skipped"].as_array().unwrap_or(&Vec::new()) {
        let text = |key: &str| file[key].as_str().unwrap().to_string();
        listed.insert(text("path"), text("error"));
    }
    for (file, reason) in [
        ("bad.ax", "parse error at 2:7: "),
        ("sub/bytes.ax", "stream did not contain valid UTF-8"),
    ] {
        let mapped = format!("## {file}\nNot in this map: {reason}");
        assert!(map.contains(&mapped), "{file}: {map}");
        let packed = format!("{file} is not in this pack: {reason}");
        assert!(pack.skeleton.contains(&packed), "{file}: {}", pack.skeleton);
        assert!(
            listed.get(file).is_some_and(|why| why.starts_with(reason)),
            "{file}: {json}"
        );
    }
}

#[test]
fn a_folder_with_only_wrong_files_names_them() {
    let root = std::env::temp_dir().join(format!("axiom-wrong-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("bad.ax"), "module bad\nfn f( { }\n").unwrap();
    std::fs::write(root.join("worse.ax"), "module worse\nstruct {\n").unwrap();
    let map = axiom::superopt::build_repo_spec_index(&root);
    let pack = build_workspace_context_pack(&root, None, 1);
    std::fs::remove_dir_all(&root).unwrap();
    for shown in [
        map.map_or_else(|e| e, |index| index.index_markdown),
        pack.map_or_else(|e| e, |pack| pack.skeleton),
    ] {
        for part in ["bad.ax", "parse error at 2:7", "worse.ax", "error at 2:8"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
    }
}

#[test]
fn a_context_pack_shows_who_can_use_an_item() {
    let source = "module a
        pub fn open() -> u64 { 1 }
        priv fn hidden() -> u64 { 2 }
        fn plain() -> u64 { open() + hidden() }
    ";
    for args in [&["context-pack"][..], &["context-pack", "--focus", "plain"]] {
        let (out, _) = support::cli(source, args, 0);
        has_lines(
            &out,
            &[
                "pub fn open() -> u64 { /* ... */ }",
                "priv fn hidden() -> u64 { /* ... */ }",
                "fn plain() -> u64 { /* ... */ }",
            ],
        );
    }
}

#[test]
fn a_context_pack_needs_a_focus_that_exists() {
    let source = "module a
        struct Point { x: u64 }
        impl Point { fn twice(self) -> u64 { self.x * 2 } }
        fn caller(p: Point) -> u64 { p.twice() }
        fn other() -> u64 { 1 }
    ";
    let pack = |focus: &str, exit| support::cli(source, &["context-pack", "--focus", focus], exit);
    for (focus, shown) in [
        ("caller", "[FOCUS]\nfn caller(p: Point) -> u64"),
        (
            "Point.twice",
            "[FOCUS]\nimpl Point {\n    fn twice(self) -> u64;",
        ),
    ] {
        let (out, _) = pack(focus, 0);
        assert!(out.contains(shown), "{focus}: {out}");
        assert!(!out.contains("fn other"), "{focus}: {out}");
    }
    for focus in ["nothing", "Point.nothing", "Other.twice"] {
        let (out, err) = pack(focus, 1);
        assert!(out.is_empty(), "{focus}: {out}");
        let reason = format!("no file declares `{focus}`");
        assert!(err.contains(&reason), "{focus}: {err}");
    }
}

#[test]
fn a_context_pack_finds_who_uses_the_focus_in_other_files() {
    let root = temp_folder();
    let library = "module lib_b
        pub struct Token { v: u64 }
        impl Token { pub fn twice(self) -> u64 { self.v * 2 } }
        pub fn make_token(v: u64) -> Token { new Token { v: v } }
        pub fn a() -> u64 { 1 }
    ";
    let main = "module main
        import lib_b;
        fn total() -> u64 { let t = lib_b::make_token(5); t.twice() }
        fn number() -> u64 { 97 }
    ";
    std::fs::write(root.join("lib_b.ax"), library).unwrap();
    std::fs::write(root.join("main.ax"), main).unwrap();
    let ws = load_workspace(&root).unwrap();
    assert!(!acp::analyze_module(&ws.merged).tier0.has_errors());

    let pack = |focus| {
        let pack = build_workspace_context_pack(&root, Some(focus), 1).unwrap();
        pack.skeleton
    };
    let token = "pub struct Token {\n    v: u64,\n}\n";
    let caller = "fn total() -> u64 { /* ... */ }\n";
    for (focus, shown, neighbours) in [
        (
            "Token.twice",
            "impl Token {\n    fn twice(self) -> u64;\n}\n",
            &[token, caller][..],
        ),
        (
            "twice",
            "impl Token {\n    fn twice(self) -> u64;\n}\n",
            &[token, caller],
        ),
        (
            "make_token",
            "pub fn make_token(v: u64) -> Token { /* ... */ }\n",
            &[token, caller],
        ),
        // The bytes of the number 97 are the letter `a`.
        ("a", "pub fn a() -> u64 { /* ... */ }\n", &[]),
        ("number", "fn number() -> u64 { /* ... */ }\n", &[]),
    ] {
        let text = pack(focus);
        let (before, after) = text.split_once(" [FOCUS]\n").unwrap();
        let hash = before.rsplit_once("// #").map_or("", |(_, hash)| hash);
        assert!(
            hash.len() == 12 && hash.chars().all(|c| c.is_ascii_hexdigit()),
            "{focus}: {text}"
        );
        assert!(after.starts_with(shown), "{focus}: {text}");
        for neighbour in neighbours {
            assert!(text.contains(neighbour), "{focus}, {neighbour}: {text}");
        }
        // One line with a hash for each item.
        let items = text.matches("// #").count();
        assert_eq!(items, 1 + neighbours.len(), "{focus}: {text}");
    }
}

#[test]
fn a_context_pack_tells_items_of_one_name_apart() {
    let p = "module lib
        pub struct P { x: u64 }
        impl P { pub fn area(self) -> u64 { self.x } }
    ";
    let mut faults = Vec::new();
    for (focus, shown, absent, lib, app) in [
        (
            "caller",
            "pub fn total(a: u64) -> u64",
            "fn total() -> u64",
            "module lib
            pub fn total(a: u64) -> u64 { a + 1 }",
            "module app
            import lib;
            fn total() -> u64 { 2 }
            fn caller(a: u64) -> u64 { lib::total(a) }",
        ),
        (
            "mk",
            "impl P {\n    fn area(self) -> u64;",
            "fn other",
            p,
            "module app
            import lib;
            struct Q { y: u64 }
            impl Q { fn area(self) -> u64 { self.y } }
            fn mk(p: P) -> u64 { p.area() }
            fn other() -> u64 { 1 }",
        ),
        (
            "P.area",
            "impl Q {\n    fn area(self) -> u64;",
            "fn other",
            p,
            "module app
            import lib;
            struct Q { p: P }
            impl Q { fn area(self) -> u64 { return self.p.area(); } }
            fn other() -> u64 { 1 }",
        ),
        (
            "A.get",
            "[FOCUS]\nimpl A {\n    fn get(self) -> u64;",
            "impl B",
            "module lib
            pub struct A { x: u64 }
            impl A { pub fn get(self) -> u64 { self.x } }
            pub struct B1 { y: u64 }
            impl B1 { pub fn get(self) -> u64 { self.y } }",
            "module app
            import lib;
            struct B2 { y: u64 }
            impl B2 { fn get(self) -> u64 { self.y } }",
        ),
        (
            "P.target",
            "[FOCUS]\nimpl<T> P<T> {\n    fn target(self) -> u64;",
            "fn other",
            "module lib
            pub struct P<T> { v: T, n: u64 }
            impl<T> P<T> { pub fn target(self) -> u64 { self.n } }",
            "module app
            import lib;
            fn other() -> u64 { 1 }",
        ),
    ] {
        let root = temp_folder();
        std::fs::write(root.join("lib.ax"), lib).unwrap();
        std::fs::write(root.join("app.ax"), app).unwrap();
        let ws = load_workspace(&root.join("app.ax")).unwrap();
        let checked = acp::analyze_module(&ws.merged).tier0;
        assert!(!checked.has_errors(), "{app}: {:?}", checked.diagnostics);
        let text = build_workspace_context_pack(&root, Some(focus), 1)
            .map_or_else(|why| why, |pack| pack.skeleton);
        if !text.contains(shown) || text.contains(absent) {
            faults.push(format!("{focus} of {app}:\n{text}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn a_context_pack_follows_the_imports_of_a_file() {
    let mut faults = Vec::new();
    for (focus, shown, absent, files) in [
        // `db` is the alias of one module and the name of another.
        (
            "price",
            "// === file: fake_db.ax (module fake_db) ===",
            "// === file: db.ax",
            [
                "module db
                pub fn load(id: u64) -> u64 { return id * 100; }",
                "module fake_db
                pub fn load(id: u64) -> u64 { return 7; }",
                "module app_test
                import fake_db as db;
                fn price(id: u64) -> u64 { return db::load(id) + 1; }",
            ],
        ),
        (
            "S.show",
            "[FOCUS]\nimpl Show for db::S {\n    fn show(self) -> u64;",
            "fn load",
            [
                "module db
                pub struct S { id: u64 }",
                "module fake_db
                pub fn load(id: u64) -> u64 { return 7; }",
                "module app_test
                import db;
                trait Show { fn show(self) -> u64; }
                impl Show for db::S { fn show(self) -> u64 { return self.id; } }",
            ],
        ),
    ] {
        let root = temp_folder();
        for (name, text) in ["db.ax", "fake_db.ax", "app_test.ax"].iter().zip(files) {
            std::fs::write(root.join(name), text).unwrap();
        }
        let ws = load_workspace(&root.join("app_test.ax")).unwrap();
        let checked = acp::analyze_module(&ws.merged).tier0;
        assert!(!checked.has_errors(), "{focus}: {:?}", checked.diagnostics);
        let text = build_workspace_context_pack(&root, Some(focus), 1)
            .map_or_else(|why| why, |pack| pack.skeleton);
        if !text.contains(shown) || text.contains(absent) {
            faults.push(format!("{focus}:\n{text}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn heal_accepts_a_module_that_is_imported_under_another_name() {
    let root = temp_folder();
    let library = "module lib_a\npub fn half(n: u64, d: u64) -> u64 { n / d }\n";
    let main = "module main\nimport lib_a as la;\nfn main() -> u64 { la::half(10, 2) }\n";
    std::fs::write(root.join("lib_a.ax"), library).unwrap();
    std::fs::write(root.join("main.ax"), main).unwrap();
    let healed = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&root)
        .args(["heal", ".", "--json"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&healed.stdout);
    assert!(healed.status.success(), "{report}");
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["tier0_errors_before"], 0, "{report}");
    assert_eq!(report["tier0_errors_after"], 0, "{report}");
    assert_eq!(report["audit_gate_passed"], true, "{report}");
}

#[test]
fn explain_names_the_table_of_each_loop() {
    let mut faults = Vec::new();
    for (body, wanted) in [
        (
            "let mut acc: u64 = First.len(); for i in 0..Second.len() { acc = acc + Second[i].b; } acc",
            &["Second"][..],
        ),
        (
            "let mut acc: u64 = 0; for i in 0..Second.len() { acc = acc + Second[i].b + First.len(); } acc",
            &["Second"],
        ),
        (
            "let mut acc: u64 = Second.len(); for i in 0..First.len() { acc = acc + First[i].a; } acc",
            &["First"],
        ),
        (
            "let mut acc: u64 = 0;
             for i in 0..First.len() { acc = acc + First[i].a; }
             for i in 0..Second.len() { acc = acc + Second[i].b; } acc",
            &["First", "Second"],
        ),
        (
            "arena { for i in 0..Second.len() { Second[i].b = First.len(); } } 0",
            &["Second"],
        ),
    ] {
        let source = format!(
            "module m
             table First {{ a: u64 }}
             table Second {{ b: u64 }}
             fn work() -> u64 uses {{ First, Second }} {{ {body} }}"
        );
        support::cli(&source, &["check"], 0);
        let (out, _) = support::cli(&source, &["explain", "--json"], 0);
        let report: serde_json::Value = serde_json::from_str(&out).unwrap();
        // No loop here has a closed form.
        if out.contains("synthesis eliminated") {
            faults.push(format!("{body}: a loop is gone\n{out}"));
        }
        let hints = &report["functions"][0]["missed_opportunities"];
        let hints = hints.as_array().unwrap().iter();
        let mut named: Vec<&str> = hints
            .flat_map(|hint| hint.as_str().unwrap().split("`for i in 0..").skip(1))
            .map(|text| text.split(".len()").next().unwrap())
            .collect();
        named.dedup();
        if named != wanted {
            faults.push(format!("{body}: {named:?}\n{out}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n\n"));
}

#[test]
fn the_loops_that_explain_recommends_are_offloaded() {
    let explain = |body: &str| -> serde_json::Value {
        let source = format!(
            "module m
             table Ledger {{ col: u64, other: u64 }}
             fn work(n: u64) -> u64 uses {{ Ledger }} {{ let mut acc: u64 = 0; {body} acc }}"
        );
        support::cli(&source, &["check"], 0);
        let (out, _) = support::cli(&source, &["explain", "--json"], 0);
        serde_json::from_str(&out).unwrap()
    };
    let offloaded = |report: &serde_json::Value| {
        let loops = &report["summary"]["auto_gpu_loops_offloaded"];
        loops.as_u64().unwrap()
    };
    for body in [
        "for i in 0..n { Ledger[i].other = Ledger[i].other * 3 + 7; }",
        "for i in 0..n { acc = acc + Ledger[i].other; }",
    ] {
        let report = explain(body);
        assert_eq!(offloaded(&report), 0, "{report}");
        let hints = report["functions"][0]["missed_opportunities"]
            .as_array()
            .unwrap();
        let hints = hints.iter().map(|hint| hint.as_str().unwrap());
        let quoted = hints.flat_map(|hint| hint.split('`').skip(1).step_by(2));
        let loops: Vec<&str> = quoted.filter(|text| text.starts_with("for ")).collect();
        assert_eq!(loops.len(), 2, "{report}");
        let report = explain(&loops.join("\n"));
        assert_eq!(offloaded(&report), 2, "{loops:?}: {report}");
    }
}
