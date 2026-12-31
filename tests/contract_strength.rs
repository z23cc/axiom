use crate::support;
use axiom::acp::{McpState, handle_mcp_message};
use serde_json::{Value, json};

const WEAK: &str = "module contracts
fn f(x: u64) -> u64 requires { x > 0, x <= 10 } ensures |r| { r <= 11 } { x + 1 }";

fn check(src: &str, args: &[&str], exit: i32) -> Value {
    serde_json::from_str(&support::cli(src, args, exit).0).unwrap()
}

#[test]
fn only_a_proven_observable_change_survives() {
    let src = format!("{WEAK}
fn exact(x: u64) -> u64 requires {{ x > 0, x <= 10 }} ensures |r| {{ r == x + 1 }} {{ x + 1 }}
fn tie(x: u64, y: u64) -> u64 ensures |r| {{ r >= x, r >= y }} {{ if x < y {{ y }} else {{ x }} }}
fn trap(x: u64) -> u64 requires {{ x < 10 }} ensures |r| {{ r == x + 1 }} {{ x + 1 }}
fn same(x: u64) -> u64 requires {{ x == 0 }} ensures |r| {{ r == x }} {{ x + 0 }}
fn arbitrary(x: u64) -> u64 ensures |r| {{ r >= 0 }} {{ x }}
fn collision(__arbitrary_return: u64) -> u64 ensures |r| {{ r == __arbitrary_return }} {{ __arbitrary_return }}");
    let normal = check(&src, &["check", "--json"], 0);
    assert!(normal.get("contract_strength").is_none());
    let detail = check(&src, &["check", "--json", "--strength"], 0);
    assert_eq!(normal["tier1_verifications"], detail["tier1_verifications"]);
    let rows = &detail["contract_strength"];
    assert_eq!(rows[0]["warning"], "WEAK_OR_VACUOUS_ENSURES");
    assert_eq!(rows[0]["vacuous"], false);
    let m = &rows[0]["mutants"][0];
    assert_eq!(m["outcome"], "survived");
    assert_eq!(m["from"], "+");
    assert_eq!(m["to"], "-");
    let val = |k: &str| m["witness"][k].as_str().unwrap().parse::<u64>().unwrap();
    assert_eq!(val("old_result"), val("x") + 1);
    assert_eq!(val("new_result"), val("x") - 1);
    for (i, outcome) in [
        "rejected_by_ensures",
        "equivalent",
        "rejected_by_safety",
        "equivalent",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(rows[i + 1]["mutants"][0]["outcome"], *outcome);
        assert!(rows[i + 1]["warning"].is_null());
    }
    assert_eq!(rows[5]["vacuous"], true);
    assert_eq!(rows[5]["warning"], "WEAK_OR_VACUOUS_ENSURES");
    assert_eq!(rows[6]["vacuous"], false);
}

#[test]
fn contradictory_domain_and_failed_proofs_are_never_scored() {
    for src in [
        WEAK.replace("x > 0", "x > 20"),
        WEAK.replace("r <= 11", "r == 0"),
    ] {
        let r = check(&src, &["check", "--strength", "--json"], 2);
        assert_eq!(r["status"], "PROOF_FAILED");
        assert_eq!(r["contract_strength"], json!([]));
    }
}

#[test]
fn audit_is_opt_in_and_inference_filters_type_tautologies() {
    let (out, _) = support::workspace(
        WEAK,
        &[("new.ax", WEAK)],
        &["audit-diff", "new.ax", "--strength", "--json"],
        2,
    );
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["passed"], false);
    assert_eq!(r["axiom_violations"][0]["kind"], "WEAK_OR_VACUOUS_ENSURES");
    assert_eq!(r["tier1_proven"], 1);
    assert!(axiom::acp::audit_diff_modules(WEAK, WEAK).unwrap().passed);
    let src = "module m\nfn id(x: u64) -> u64 requires { x == 18446744073709551615 } { x }";
    let r = check(src, &["infer-specs", "--strength", "--json"], 0);
    assert_eq!(r["inferred_count"], 1, "{r}");
    assert_eq!(r["inferred"][0]["clause"], "res == x");
    assert_eq!(r["contract_strength"][0]["vacuous"], false);
}

#[test]
fn incremental_check_marks_the_mutation_limit() {
    let src = format!(
        "module m\nfn f(x: u64) -> u64 ensures |r| {{ r == x }} {{ x {} }}",
        " + 0".repeat(9)
    );
    let r = check(&src, &["check", "--incremental", "--strength", "--json"], 0);
    assert_eq!(r["ok"], true);
    let row = &r["contract_strength"][0];
    assert_eq!(row["truncated"], true);
    assert_eq!(row["mutants"].as_array().unwrap().len(), 8);
    assert!(row["warning"].is_null());
}

#[test]
fn mcp_exposes_the_same_checks_even_on_a_warm_proof_cache() {
    let mut state = McpState::default();
    let mut rpc = |request: Value| -> Value {
        let s = handle_mcp_message(&mut state, &request.to_string()).unwrap();
        serde_json::from_str(&s).unwrap()
    };
    let list = rpc(json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}));
    for tool in ["axiom_check", "axiom_audit_diff", "axiom_infer_specs"] {
        let schema = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == tool)
            .unwrap();
        assert_eq!(
            schema["inputSchema"]["properties"]["check_strength"]["type"],
            "boolean"
        );
    }
    for (i, tool) in [
        "axiom_check",
        "axiom_check",
        "axiom_audit_diff",
        "axiom_infer_specs",
    ]
    .iter()
    .enumerate()
    {
        let args = if *tool == "axiom_audit_diff" {
            json!({"old_source":WEAK,"new_source":WEAK,"check_strength":true})
        } else if *tool == "axiom_check" {
            json!({"source":WEAK,"check_strength":true,"compact":false})
        } else {
            json!({"source":WEAK,"check_strength":true})
        };
        let r = rpc(
            json!({"jsonrpc":"2.0","id":i+1,"method":"tools/call","params":{"name":tool,"arguments":args}}),
        );
        let data: Value =
            serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            data["contract_strength"][0]["mutants"][0]["outcome"], "survived",
            "{tool} {data}"
        );
        if i == 1 {
            assert_eq!(data["z3_cache_hits"], 1);
        }
    }
}

#[test]
fn compound_assignment_and_wrapping_arithmetic_keep_their_domains() {
    let src = WEAK.replace("x + 1", "let mut y = x; y += 1; y");
    let r = check(&src, &["check", "--strength", "--json"], 0);
    let change = &r["contract_strength"][0]["mutants"][0];
    assert_eq!(change["from"], "+=");
    assert_eq!(change["to"], "-=");
    assert_eq!(change["outcome"], "survived");
    let src = "module wrap\nfn f(x: u64) -> u64 ensures |r| { r == x +% 1 } { x +% 1 }";
    let r = check(src, &["check", "--strength", "--json"], 0);
    let change = &r["contract_strength"][0]["mutants"][0];
    assert_eq!(change["to"], "-%");
    assert_eq!(change["outcome"], "rejected_by_ensures");
}

#[test]
fn a_fee_bound_allows_both_a_wrong_scale_and_a_zero_stub() {
    let body = "module fees
fn fee(amount: u64, rate: u64) -> u64
requires { amount <= 1000000000000, rate <= 10000 }
ensures |r| { r <= amount }
{ (amount * rate) / 10000 }";
    let precise = body.replace("r <= amount", "r <= amount, r == (amount * rate) / 10000");
    for (src, outcome) in [
        (body, "survived"),
        (precise.as_str(), "rejected_by_ensures"),
    ] {
        let r = check(src, &["check", "--strength", "--json"], 0);
        let row = &r["contract_strength"][0];
        assert_eq!(row["mutants"][0]["to"], "100000");
        assert_eq!(row["mutants"][1]["to"], "0");
        assert_eq!(row["mutants"][2]["to"], "amount");
        for mutant in row["mutants"].as_array().unwrap() {
            assert_eq!(mutant["outcome"], outcome, "{mutant}");
        }
        assert_eq!(row["warning"].is_null(), outcome != "survived");
    }
}

#[test]
fn determinacy_can_distinguish_two_allowed_results_without_a_surviving_mutant() {
    let src = "module choices
fn f(x: u64) -> u64 ensures |r| { r == x || r == 999 } { x }
fn fixed(x: u64) -> u64 ensures |r| { r >= x, r <= x } { x }
fn any(__left_result: bool) -> bool ensures |r| { r || !r } { __left_result }
fn unsupported(x: u64) -> u64 ensures |r| { if x > 4 { r == x } else { r == 4 } } { if x > 4 { x } else { 4 } }";
    let report = check(src, &["check", "--strength", "--json"], 0);
    let rows = &report["contract_strength"];
    let f = &rows[0];
    assert!(f["warning"].is_null(), "{f}");
    let d = &f["determinacy"];
    assert_eq!(d["status"], "multiple", "{d}");
    let x = &d["inputs"]["x"];
    assert_ne!(d["results"][0], d["results"][1]);
    for v in d["results"].as_array().unwrap() {
        assert!(v == x || v == "999");
    }
    assert_eq!(rows[1]["determinacy"]["status"], "unique");
    assert_eq!(rows[2]["determinacy"]["status"], "multiple", "{}", rows[2]);
    assert_eq!(rows[3]["determinacy"]["status"], "inconclusive");
}
