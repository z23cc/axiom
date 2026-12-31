#[path = "../examples/model_check/model.rs"]
mod model;

use model::{Limits, Model, Report, Status, Violation};

const DELIVERY: &str = include_str!("../examples/model_check/delivery.ax");
const DUPLICATE: &str = include_str!("../examples/model_check/duplicate.ax");
const STALLED: &str = include_str!("../examples/model_check/stalled.ax");
const RETRY: &str = include_str!("../examples/model_check/retry.ax");

fn parse(source: &str) -> Model {
    Model::parse(source, Limits::default()).unwrap()
}

#[test]
fn exhaustive_delivery_and_replayable_failures() {
    let pass = parse(DELIVERY).check();
    assert_eq!(pass.status, Status::Holds);
    assert!(pass.exhaustive && pass.witness.is_none());
    assert_eq!((pass.states, pass.probes, pass.transitions), (4, 8, 4));

    for (source, violation, states, actions) in [
        (
            DUPLICATE,
            Violation::Invariant,
            vec![0, 1, 2, 4],
            vec![0, 1, 0],
        ),
        (STALLED, Violation::Deadlock, vec![0, 1, 2], vec![0, 1]),
        (
            RETRY,
            Violation::Cycle { loop_start: 1 },
            vec![0, 1, 2, 1],
            vec![0, 1, 0],
        ),
    ] {
        let model = parse(source);
        let encoded = serde_json::to_vec(&model.check()).unwrap();
        let report: Report = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(report.status, Status::Counterexample);
        assert_eq!(report.exhaustive, violation != Violation::Invariant);
        let trace = report.witness.as_ref().unwrap();
        assert_eq!(trace.violation, violation);
        assert_eq!(trace.states, states);
        assert_eq!(trace.actions, actions);
        model.replay(&report).unwrap();
    }
}

#[test]
fn replay_checks_source_edges_and_the_claimed_failure() {
    let model = parse(RETRY);
    let mut report = model.check();
    assert!(parse(DELIVERY).replay(&report).is_err());
    report.witness.as_mut().unwrap().actions[0] = 1; // disabled
    assert!(model.replay(&report).is_err());
    report.witness.as_mut().unwrap().actions[0] = 0;
    report.witness.as_mut().unwrap().actions[1] = 0; // enabled, wrong target
    assert!(model.replay(&report).is_err());
    report.witness.as_mut().unwrap().actions[1] = 1;
    for bad in [
        Violation::Cycle { loop_start: 3 },
        Violation::Cycle { loop_start: 0 },
        Violation::Deadlock,
        Violation::Invariant,
    ] {
        report.witness.as_mut().unwrap().violation = bad;
        assert!(model.replay(&report).is_err());
    }
    let trace = report.witness.as_mut().unwrap();
    trace.states = vec![0, 1, 3];
    trace.actions = vec![0, 0];
    trace.violation = Violation::Deadlock;
    assert!(model.replay(&report).unwrap_err().contains("goal"));
}

#[test]
fn budgets_and_runtime_faults_do_not_turn_into_verdicts() {
    let exact = Limits {
        states: 4,
        probes: 8,
        ..Limits::default()
    };
    assert_eq!(
        Model::parse(DELIVERY, exact).unwrap().check().status,
        Status::Holds
    );
    for (limit, reason) in [
        (Limits { states: 3, ..exact }, "state limit"),
        (Limits { probes: 7, ..exact }, "probe limit"),
        (
            Limits {
                steps_per_call: 1,
                ..exact
            },
            "exhausted",
        ),
    ] {
        let result = Model::parse(DELIVERY, limit).unwrap().check();
        assert_eq!(result.status, Status::Inconclusive);
        assert!(!result.exhaustive && result.witness.is_none());
        assert!(result.reason.unwrap().contains(reason));
    }
    let failing = DELIVERY.replace("return 1;", "return 1 / s;");
    let report = parse(&failing).check();
    assert_eq!(report.status, Status::Inconclusive);
    assert!(report.reason.unwrap().contains("transition"));
}

#[test]
fn initial_failure_and_safety_after_goal_are_both_checked() {
    for (bad, expected) in [(0, vec![0]), (2, vec![0, 1, 2])] {
        let source = DELIVERY
            .replace("s == 3", "s == 0")
            .replace("s != 4", &format!("s != {bad}"));
        let model = parse(&source);
        let report = model.check();
        assert_eq!(report.witness.as_ref().unwrap().states, expected);
        model.replay(&report).unwrap();
    }
    // A cycle reached only through a goal does not falsify AF goal.
    assert_eq!(
        parse(&RETRY.replace("s == 3", "s == 1")).check().status,
        Status::Holds
    );
}

#[test]
fn all_two_state_graphs_and_goal_sets_match_the_closed_form() {
    for edges in 0u64..16 {
        for goals in 0u64..4 {
            let source = format!(
                "pure module small
fn initial() -> u64 {{ 0 }}
fn action_count() -> u64 {{ 2 }}
fn enabled(s: u64, a: u64) -> bool {{ ({edges} >> (s * 2 + a)) % 2 == 1 }}
fn transition(s: u64, a: u64) -> u64 {{ a }}
fn safe(s: u64) -> bool {{ true }}
fn goal(s: u64) -> bool {{ ({goals} >> s) % 2 == 1 }}"
            );
            let model = parse(&source);
            let report = model.check();
            // Either 0 is a goal, or it must have exactly one successor, the goal 1.
            let holds = goals & 1 == 1 || (edges & 3 == 2 && goals & 2 == 2);
            assert!(report.exhaustive, "{report:?}");
            assert_eq!(
                report.status == Status::Holds,
                holds,
                "edges={edges} goals={goals}"
            );
            if !holds {
                model.replay(&report).unwrap();
            }
        }
    }
}

#[test]
fn model_boundary_requires_pure_complete_and_typed_functions() {
    for bad in [
        DELIVERY.replace("pure module", "module"),
        DELIVERY.replace("fn safe", "fn missing"),
        DELIVERY.replace("fn initial() -> u64 { 0 }", "fn initial() -> bool { true }"),
        DELIVERY.replace(
            "fn goal",
            "fn effectful() uses { Console } { Console.print(1); } fn goal",
        ),
    ] {
        assert!(Model::parse(&bad, Limits::default()).is_err());
    }
}
