#[allow(dead_code)]
mod support;

use serde_json::Value;

const CLUSTER: &str = include_str!("../examples/ledger/cluster.ax");
const LEDGER: &str = include_str!("../examples/ledger/ledger.ax");
const NO_LOSS: &str = "sim://cluster:0x1/3/0/0";

fn simulate(cluster: &str, ledger: &str, seed: &str, exit: i32) -> Value {
    let (out, _) = support::workspace(
        cluster,
        &[("ledger.ax", ledger)],
        &["cluster-sim", "--seed", seed, "--json"],
        exit,
    );
    serde_json::from_str(&out).unwrap()
}

fn assert_conserved(report: &Value, deliveries: u64) {
    assert_eq!(report["status"], "CLUSTER_VERIFIED");
    assert_eq!(report["nodes"], 3);
    assert_eq!(report["seeds_tested"], 1);
    assert_eq!(report["total_deliveries"], deliveries);
    assert!(report["invariant_checks"].as_u64().unwrap() >= deliveries);
    assert_eq!(report["final_checks"], 1);
    let last = &report["last_run"];
    assert_eq!(last["stop_reason"], "quiescent");
    assert_eq!(last["pending_messages"], 0);
    assert_eq!(last["expected_sum"], 60);
    assert_eq!(last["expected_final_sum"], 60);
    assert_eq!(last["final_sum"], 60);
}

#[test]
fn an_empty_inbox_still_requires_conservation() {
    let report = simulate(CLUSTER, LEDGER, "sim://cluster:0x1/3/100/0", 0);
    assert_conserved(&report, 0);
    assert_eq!(report["total_drops"], 4);
    assert_eq!(report["invariant_checks"], 0);
    let short = LEDGER.replacen("new State { left,", "new State { left: left - 1,", 1);
    assert_ne!(short, LEDGER);
    let failure = simulate(CLUSTER, &short, "sim://cluster:0x1/3/100/0", 2);
    assert_eq!(failure["status"], "CLUSTER_BUG_FOUND");
    assert_eq!(failure["last_run"]["final_sum"], 59);
    assert_eq!(failure["final_checks"], 1);
}

#[test]
fn ledger_conserves_funds_through_retry_rejection_and_reverse_transfer() {
    let report = simulate(CLUSTER, LEDGER, NO_LOSS, 0);
    assert_conserved(&report, 4);
    assert_eq!(report["total_drops"], 0);
    assert_eq!(report["total_duplicates"], 0);
}

#[test]
fn ledger_replays_dropped_and_duplicated_transfers() {
    let report = simulate(CLUSTER, LEDGER, "sim://cluster:0x2/3/25/40", 0);
    assert_conserved(&report, 8);
    assert_eq!(report["total_drops"], 4);
    assert_eq!(report["total_duplicates"], 8);
    let replay = report["last_run"]["replay_seed"].as_str().unwrap();
    assert_eq!(simulate(CLUSTER, LEDGER, replay, 0), report);
}

#[test]
fn owner_detects_a_reapplied_transfer_even_when_the_total_is_unchanged() {
    // IDs 1, 3, 1, 2 arrive in order. Only apply loses the owner's retry metadata.
    let call = "apply(before, cmd)";
    assert_eq!(CLUSTER.matches(call).count(), 1);
    let broken = CLUSTER.replace(call, "apply(initial(before.left, before.right), cmd)");
    let report = simulate(&broken, LEDGER, NO_LOSS, 2);
    assert_eq!(report["status"], "CLUSTER_BUG_FOUND");
    let failure = &report["failure"];
    assert_eq!(failure["original_steps"], 3);
    let fault = failure["fault"].as_str().unwrap();
    assert!(fault.contains("node 0 fault: assertion failed"), "{fault}");
    let replay = failure["replay_seed"].as_str().unwrap();
    assert_eq!(simulate(&broken, LEDGER, replay, 2), report);
}
