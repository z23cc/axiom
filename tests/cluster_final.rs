use axiom::cluster_sim::{
    ChaosConfig, ClusterEvent, ClusterSimReport, render_cluster_sim_json, simulate_cluster,
};
use axiom::parser::parse_module;

const COUNTER: &str = r#"module cluster_final
table Counter { value: u64, }
fn on_init(node: u64, n: u64) uses { Counter, Net } {
    let key = Counter.insert(1);
    if node != 0 { Net.send(0, 1, 1, node); }
}
fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses { Counter } {
    Counter[0].value += payload;
}
fn node_metric(node: u64) -> u64 uses { Counter } { Counter[0].value }
"#;
const FINAL: &str = "fn expected_final_sum(num_nodes: u64) -> u64 { 2 * num_nodes - 1 }";
const BOUND: &str = "fn expected_cluster_sum(num_nodes: u64) -> u64 { 2 * num_nodes }";

fn network() -> ChaosConfig {
    ChaosConfig {
        num_nodes: 3,
        seeds: 1,
        drop_pct: 0,
        dup_pct: 0,
        fixed_seed: None,
    }
}

fn run(hooks: &[&str], config: ChaosConfig) -> ClusterSimReport {
    let module = parse_module(&format!("{COUNTER}{}", hooks.join("\n"))).unwrap();
    simulate_cluster(&module, config).unwrap()
}

#[test]
fn no_messages_still_checks_the_final_sum_once_per_seed() {
    let report = run(
        &[FINAL],
        ChaosConfig {
            num_nodes: 1,
            seeds: 3,
            ..network()
        },
    );
    assert_eq!(report.status, "CLUSTER_VERIFIED");
    assert_eq!(report.seeds_tested, 3);
    assert_eq!(report.total_deliveries, 0);
    assert_eq!(report.invariant_checks, 0);
    assert_eq!(report.final_checks, 3);
    assert_eq!(report.unchecked_seeds, 0);
    let last = report.last_run.unwrap();
    assert_eq!(last.stop_reason, "quiescent");
    assert_eq!(last.invariant_checks, 0);
    assert_eq!(last.final_checks, 1);
    assert_eq!(last.expected_sum, None);
    assert_eq!(last.expected_final_sum, Some(1));
    assert_eq!(last.final_sum, Some(1));
}

#[test]
fn a_wrong_initial_sum_has_a_zero_step_counterexample() {
    let report = run(
        &["fn expected_final_sum(num_nodes: u64) -> u64 { num_nodes + 1 }"],
        ChaosConfig {
            num_nodes: 1,
            ..network()
        },
    );
    assert_eq!(report.status, "CLUSTER_BUG_FOUND");
    assert_eq!(report.final_checks, 1);
    let failure = report.failure.unwrap();
    assert_eq!(failure.original_steps, 0);
    assert!(failure.shrunk_trace.is_empty());
}

#[test]
fn dropping_every_message_replays_the_shortfall_and_keeps_both_drops() {
    let config = ChaosConfig {
        drop_pct: 100,
        ..network()
    };
    let unchecked = run(&[BOUND], config);
    assert_eq!(unchecked.status, "CLUSTER_INCONCLUSIVE");
    assert_eq!(unchecked.unchecked_seeds, 1);
    assert_eq!(unchecked.final_checks, 0);
    assert_eq!(unchecked.last_run.unwrap().expected_final_sum, None);

    let report = run(&[BOUND, FINAL], config);
    assert_eq!(report.status, "CLUSTER_BUG_FOUND");
    assert_eq!(report.total_drops, 2);
    assert_eq!(report.total_deliveries, 0);
    assert_eq!(report.invariant_checks, 0);
    assert_eq!(report.final_checks, 1);
    assert_eq!(report.unchecked_seeds, 0);
    let last = report.last_run.as_ref().unwrap();
    assert_eq!(last.pending_messages, 0);
    assert_eq!(last.final_sum, Some(3));
    assert_eq!(last.expected_final_sum, Some(5));

    let failure = report.failure.as_ref().unwrap();
    assert_eq!(failure.original_steps, 2);
    assert_eq!(failure.shrunk_trace.len(), 2);
    // Removing either drop leaves a message in flight, so the sum cannot be checked.
    for id in [1, 2] {
        assert!(failure.shrunk_trace.contains(&ClusterEvent::Drop {
            src: id,
            dst: 0,
            kind: 1,
            payload: 1,
            msg_id: id,
        }));
    }
    let replay = ChaosConfig::default()
        .with_replay(Some(&failure.replay_seed))
        .unwrap();
    let repeated = run(&[BOUND, FINAL], replay);
    assert_eq!(
        render_cluster_sim_json(&repeated),
        render_cluster_sim_json(&report)
    );
}

#[test]
fn delivery_bound_allows_slack_and_final_equality_waits_for_the_last_delivery() {
    let report = run(
        &[BOUND, FINAL],
        ChaosConfig {
            seeds: 3,
            ..network()
        },
    );
    assert_eq!(report.status, "CLUSTER_VERIFIED");
    assert_eq!(report.invariant_checks, 6);
    assert_eq!(report.final_checks, 3);
    assert_eq!(report.unchecked_seeds, 0);
    let last = report.last_run.as_ref().unwrap();
    assert_eq!(last.invariant_checks, 2);
    assert_eq!(last.final_checks, 1);
    assert_eq!(last.expected_sum, Some(6));
    assert_eq!(last.expected_final_sum, Some(5));
    assert_eq!(last.final_sum, Some(5));
    let json: serde_json::Value = serde_json::from_str(&render_cluster_sim_json(&report)).unwrap();
    assert_eq!(json["final_checks"], 3);
    assert_eq!(json["last_run"]["final_checks"], 1);
    assert_eq!(json["last_run"]["expected_final_sum"], 5);
}

#[test]
fn final_excess_fails_even_without_a_delivery_bound() {
    let report = run(
        &["fn expected_final_sum(num_nodes: u64) -> u64 { num_nodes }"],
        network(),
    );
    assert_eq!(report.status, "CLUSTER_BUG_FOUND");
    assert_eq!(report.total_deliveries, 2);
    assert_eq!(report.invariant_checks, 0);
    assert_eq!(report.final_checks, 1);
    let last = report.last_run.unwrap();
    assert_eq!(last.final_sum, Some(5));
    assert_eq!(last.expected_final_sum, Some(3));
}

#[test]
fn delivery_violation_stops_before_the_final_check() {
    let report = run(
        &[
            "fn expected_cluster_sum(num_nodes: u64) -> u64 { num_nodes }",
            FINAL,
        ],
        network(),
    );
    assert_eq!(report.status, "CLUSTER_BUG_FOUND");
    assert_eq!(report.total_deliveries, 1);
    assert_eq!(report.invariant_checks, 1);
    assert_eq!(report.final_checks, 0);
    assert_eq!(report.unchecked_seeds, 0);
    let last = report.last_run.unwrap();
    assert_eq!(last.pending_messages, 1);
    assert_eq!(last.final_sum, Some(4));
}

#[test]
fn pending_messages_after_eighty_steps_skip_the_final_check() {
    let config = ChaosConfig {
        dup_pct: 100,
        ..network()
    };
    let loose_bound = "fn expected_cluster_sum(num_nodes: u64) -> u64 { 100 }";
    for (hooks, checks, unchecked) in [(&[FINAL][..], 0, 1), (&[loose_bound, FINAL][..], 80, 0)] {
        let report = run(hooks, config);
        assert_eq!(report.status, "CLUSTER_INCONCLUSIVE");
        assert_eq!(report.step_limit_seeds, 1);
        assert_eq!(report.total_deliveries, 80);
        assert_eq!(report.invariant_checks, checks);
        assert_eq!(report.final_checks, 0);
        assert_eq!(report.unchecked_seeds, unchecked);
        let last = report.last_run.unwrap();
        assert_eq!(last.stop_reason, "step_limit");
        assert_eq!(last.pending_messages, 2);
        assert_eq!(last.final_checks, 0);
    }
}
