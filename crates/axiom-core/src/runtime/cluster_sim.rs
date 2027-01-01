//! Deterministic distributed simulation with replayable network choices.
//! Both the original schedule and shrink candidates run through the same
//! message queue. A delivery is only possible after its matching send.

use crate::ast::*;

pub fn parse_sim_seed(value: &str) -> Result<u64, String> {
    let raw = value.strip_prefix("sim://").unwrap_or(value);
    u64::from_str_radix(raw.strip_prefix("0x").unwrap_or(raw), 16)
        .map_err(|_| format!("invalid simulation seed: {value}"))
}
use crate::json;
use crate::runtime::{Interpreter, NetMessage, RuntimeFault, Value, VirtualWorld};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterEvent {
    Deliver {
        src: u64,
        dst: u64,
        kind: u64,
        payload: u64,
        msg_id: u64,
    },
    DuplicateDeliver {
        src: u64,
        dst: u64,
        kind: u64,
        payload: u64,
        msg_id: u64,
    },
    Drop {
        src: u64,
        dst: u64,
        kind: u64,
        payload: u64,
        msg_id: u64,
    },
}

impl ClusterEvent {
    pub fn display(&self) -> String {
        match self {
            ClusterEvent::Deliver {
                src,
                dst,
                kind,
                payload,
                msg_id,
            } => format!(
                "DELIVER   node {} -> node {} (kind={}, payload={}, msg_id={})",
                src, dst, kind, payload, msg_id
            ),
            ClusterEvent::DuplicateDeliver {
                src,
                dst,
                kind,
                payload,
                msg_id,
            } => format!(
                "[FAULT: DUPLICATE] node {} -> node {} (kind={}, payload={}, msg_id={})",
                src, dst, kind, payload, msg_id
            ),
            ClusterEvent::Drop {
                src,
                dst,
                kind,
                payload,
                msg_id,
            } => format!(
                "[FAULT: DROP]      node {} -> node {} (kind={}, payload={}, msg_id={})",
                src, dst, kind, payload, msg_id
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClusterFailure {
    pub replay_seed: String,
    pub fault: String,
    pub original_steps: usize,
    pub shrunk_trace: Vec<ClusterEvent>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ClusterRun {
    pub replay_seed: String,
    pub stop_reason: &'static str,
    pub pending_messages: usize,
    pub deliveries: usize,
    pub invariant_checks: usize,
    pub final_checks: usize,
    pub expected_final_sum: Option<u64>,
    pub expected_sum: Option<u64>,
    pub final_sum: Option<u128>,
}

#[derive(Debug, Clone)]
pub struct ClusterSimReport {
    pub module_name: String,
    pub status: String,
    pub nodes: usize,
    pub seeds_tested: usize,
    pub total_deliveries: usize,
    pub total_drops: usize,
    pub total_duplicates: usize,
    pub invariant_checks: usize,
    pub final_checks: usize,
    pub unchecked_seeds: usize,
    /// Seeds with messages left after the last tick.
    pub step_limit_seeds: usize,
    /// Seeds with a call that used up the steps of the interpreter.
    pub out_of_steps_seeds: usize,
    pub last_run: Option<ClusterRun>,
    pub failure: Option<ClusterFailure>,
}

#[derive(Debug, Clone, Copy)]
pub struct ChaosConfig {
    pub num_nodes: usize,
    pub seeds: usize,
    pub drop_pct: u64,
    pub dup_pct: u64,
    pub fixed_seed: Option<u64>,
}

impl Default for ChaosConfig {
    fn default() -> Self {
        ChaosConfig {
            num_nodes: 3,
            seeds: 150,
            drop_pct: 15,
            dup_pct: 20,
            fixed_seed: None,
        }
    }
}

impl ChaosConfig {
    /// Legacy seeds use the caller's network settings. New replay URIs also
    /// record the settings that determined the schedule.
    pub fn with_replay(mut self, replay: Option<&str>) -> Result<Self, String> {
        let Some(replay) = replay else {
            return Ok(self);
        };
        let raw = replay
            .strip_prefix("sim://cluster:")
            .or_else(|| replay.strip_prefix("sim://"))
            .unwrap_or(replay);
        let (seed, settings) = raw
            .split_once('/')
            .map_or((raw, None), |(s, rest)| (s, Some(rest)));
        self.fixed_seed = Some(parse_sim_seed(seed)?);
        if let Some(settings) = settings {
            let mut fields = settings.split('/');
            self.num_nodes = fields
                .next()
                .and_then(|s| s.parse().ok())
                .filter(|nodes| *nodes > 0)
                .ok_or("invalid replay node count")?;
            self.drop_pct = fields
                .next()
                .and_then(|s| s.parse().ok())
                .filter(|percent| *percent <= 100)
                .ok_or("invalid replay drop percentage")?;
            self.dup_pct = fields
                .next()
                .and_then(|s| s.parse().ok())
                .filter(|percent| *percent <= 100)
                .ok_or("invalid replay duplicate percentage")?;
            if fields.next().is_some() {
                return Err("unexpected cluster replay parameters".into());
            }
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Drop,
    Duplicate,
    Deliver,
}

#[derive(Clone)]
struct Step {
    action: Action,
    msg: NetMessage,
}

impl Step {
    fn into_event(self) -> ClusterEvent {
        let NetMessage {
            src,
            dst,
            kind,
            payload,
            msg_id,
        } = self.msg;
        match self.action {
            Action::Drop => ClusterEvent::Drop {
                src,
                dst,
                kind,
                payload,
                msg_id,
            },
            Action::Duplicate => ClusterEvent::DuplicateDeliver {
                src,
                dst,
                kind,
                payload,
                msg_id,
            },
            Action::Deliver => ClusterEvent::Deliver {
                src,
                dst,
                kind,
                payload,
                msg_id,
            },
        }
    }
}

/// Why a run ended early.
#[derive(PartialEq, Eq)]
enum Stop {
    Fault(String),
    /// A node used up the steps of one call. This says nothing about the cluster.
    OutOfSteps,
    /// A node does something that a simulation cannot do.
    NotSimulated(String),
}

impl Stop {
    fn of(call: String, fault: RuntimeFault) -> Self {
        match fault {
            RuntimeFault::StepLimitExceeded => Stop::OutOfSteps,
            RuntimeFault::NotSimulated(_) => Stop::NotSimulated(fault.display()),
            fault => Stop::Fault(format!("{call}: {}", fault.display())),
        }
    }
}

struct Cluster<'a> {
    nodes: Vec<Interpreter<'a>>,
    in_flight: Vec<NetMessage>,
    expected_sum: Option<u64>,
    deliveries: usize,
    checks: usize,
    last_sum: Option<u128>,
}

impl<'a> Cluster<'a> {
    fn new(
        m: &'a Module,
        count: usize,
        seed: u64,
        expected_sum: Option<u64>,
    ) -> Result<Self, Stop> {
        let mut nodes = Vec::with_capacity(count);
        let mut in_flight = Vec::new();
        for id in 0..count as u64 {
            let mut node = Interpreter::new(m, seed.wrapping_add((id + 1) * 7919));
            node.world.node_id = id;
            let mut args = [Value::U64(id), Value::U64(count as u64)];
            node.call_fn("on_init", &mut args)
                .map_err(|fault| Stop::of(format!("on_init failed on node {id}"), fault))?;
            in_flight.append(&mut node.world.outbox);
            nodes.push(node);
        }
        Ok(Self {
            nodes,
            in_flight,
            expected_sum,
            deliveries: 0,
            checks: 0,
            last_sum: None,
        })
    }

    fn check_final(&mut self, target: u64) -> Result<(), Stop> {
        // Drops never change node state. Reuse the last delivery measurement.
        let actual = match self.last_sum {
            Some(sum) => sum,
            None => measure_cluster_sum(&mut self.nodes)?,
        };
        self.last_sum = Some(actual);
        if actual != u128::from(target) {
            return Err(Stop::Fault(format!(
                "FINAL SUM VIOLATED: cluster sum {actual} != expected {target}"
            )));
        }
        Ok(())
    }

    fn apply(&mut self, pick: usize, action: Action) -> Result<(), Stop> {
        let msg = if action == Action::Duplicate {
            self.in_flight[pick].clone()
        } else {
            self.in_flight.remove(pick)
        };
        if action == Action::Drop {
            return Ok(());
        }
        let Some(node) = self.nodes.get_mut(msg.dst as usize) else {
            return Err(Stop::Fault(format!("unknown destination node {}", msg.dst)));
        };
        self.last_sum = None;
        let mut args = [msg.dst, msg.src, msg.kind, msg.payload, msg.msg_id].map(Value::U64);
        node.call_fn("on_message", &mut args)
            .map_err(|fault| Stop::of(format!("node {} fault", msg.dst), fault))?;
        self.in_flight.append(&mut node.world.outbox);
        self.deliveries += 1;
        if let Some(exp) = self.expected_sum {
            let actual = measure_cluster_sum(&mut self.nodes)?;
            self.last_sum = Some(actual);
            self.checks += 1;
            if actual > u128::from(exp) {
                return Err(Stop::Fault(format!(
                    "GLOBAL CONSERVATION VIOLATED: cluster sum {actual} > expected {exp} (duplicate/non-idempotent credit!)"
                )));
            }
        }
        Ok(())
    }
}

pub fn simulate_cluster(m: &Module, cfg: ChaosConfig) -> Result<ClusterSimReport, String> {
    let has_fn = |name: &str| {
        m.items
            .iter()
            .any(|it| matches!(it, Item::Fn(f) if f.name == name))
    };
    if !has_fn("on_init") || !has_fn("on_message") || !has_fn("node_metric") {
        return Err(
            "cluster-sim requires `on_init(node, n)`, `on_message(node, src, kind, payload, msg_id)`, and `node_metric(node) -> u64`"
                .into(),
        );
    }
    let has_expected = has_fn("expected_cluster_sum");

    let final_hook = m.items.iter().find_map(|item| match item {
        Item::Fn(f) if f.name == "expected_final_sum" => Some(f),
        _ => None,
    });
    if let Some(f) = final_hook
        && (f.params.len() != 1 || f.params[0].ty != TypeExpr::U64 || f.ret_ty != TypeExpr::U64)
    {
        return Err("expected_final_sum must take one u64 and return u64".into());
    }

    let count = if cfg.fixed_seed.is_some() {
        1
    } else {
        cfg.seeds
    };
    let mut report = ClusterSimReport {
        module_name: m.name.clone(),
        status: "CLUSTER_INCONCLUSIVE".into(),
        nodes: cfg.num_nodes,
        seeds_tested: 0,
        total_deliveries: 0,
        total_drops: 0,
        total_duplicates: 0,
        invariant_checks: 0,
        final_checks: 0,
        unchecked_seeds: 0,
        step_limit_seeds: 0,
        out_of_steps_seeds: 0,
        last_run: None,
        failure: None,
    };

    for idx in 0..count {
        let seed = cfg.fixed_seed.unwrap_or_else(|| {
            0xC105_7E00_0001u64.wrapping_add((idx as u64).wrapping_mul(0x9E3779B97F4A7C15))
        });
        let replay_seed = || {
            format!(
                "sim://cluster:0x{seed:016x}/{}/{}/{}",
                cfg.num_nodes, cfg.drop_pct, cfg.dup_pct
            )
        };
        let mut net_rng = VirtualWorld::new(seed);
        let target = |name: &str| {
            let mut probe = Interpreter::new(m, seed);
            let mut args = [Value::U64(cfg.num_nodes as u64)];
            match probe.call_fn(name, &mut args) {
                Ok(Value::U64(v)) => Ok(v),
                Ok(_) => Err(Stop::Fault(format!("{name} must return u64"))),
                Err(fault) => Err(Stop::of(format!("{name} failed"), fault)),
            }
        };
        let expected_sum = has_expected
            .then(|| target("expected_cluster_sum"))
            .transpose();
        let cluster = expected_sum.and_then(|sum| Cluster::new(m, cfg.num_nodes, seed, sum));
        let mut cluster = match cluster {
            Ok(cluster) => cluster,
            Err(Stop::Fault(fault) | Stop::NotSimulated(fault)) => return Err(fault),
            Err(Stop::OutOfSteps) => {
                report.seeds_tested += 1;
                report.unchecked_seeds += 1;
                report.out_of_steps_seeds += 1;
                report.last_run = Some(ClusterRun {
                    replay_seed: replay_seed(),
                    stop_reason: "out_of_steps",
                    pending_messages: 0,
                    deliveries: 0,
                    invariant_checks: 0,
                    final_checks: 0,
                    expected_final_sum: None,
                    expected_sum: None,
                    final_sum: None,
                });
                continue;
            }
        };
        let expected_sum = cluster.expected_sum;
        let mut trace = Vec::new();
        let mut stop = None;
        for _tick in 0..80 {
            if cluster.in_flight.is_empty() {
                break;
            }
            let pick = (net_rng.next_u64() as usize) % cluster.in_flight.len();
            let roll = net_rng.next_u64() % 100;
            let action = if roll < cfg.drop_pct {
                report.total_drops += 1;
                Action::Drop
            } else if roll < cfg.drop_pct.saturating_add(cfg.dup_pct) {
                report.total_duplicates += 1;
                Action::Duplicate
            } else {
                Action::Deliver
            };

            let msg = cluster.in_flight[pick].clone();
            trace.push(Step { action, msg });
            stop = cluster.apply(pick, action).err();
            if stop.is_some() {
                break;
            }
        }
        let mut expected_final_sum = None;
        let mut final_checks = 0;
        if stop.is_none() && cluster.in_flight.is_empty() && final_hook.is_some() {
            match target("expected_final_sum") {
                Ok(expected) => {
                    expected_final_sum = Some(expected);
                    stop = cluster.check_final(expected).err();
                    final_checks = usize::from(cluster.last_sum.is_some());
                }
                Err(Stop::Fault(fault)) => return Err(fault),
                Err(undecided) => stop = Some(undecided),
            }
        }
        if let Some(Stop::NotSimulated(reason)) = stop {
            return Err(reason);
        }
        let out_of_steps = stop == Some(Stop::OutOfSteps);
        if let Some(Stop::Fault(fault)) = stop {
            report.status = "CLUSTER_BUG_FOUND".into();
            report.failure = Some(ClusterFailure {
                replay_seed: replay_seed(),
                original_steps: trace.len(),
                shrunk_trace: shrink_cluster_trace(
                    m,
                    cfg.num_nodes,
                    seed,
                    expected_sum,
                    expected_final_sum,
                    trace,
                    &fault,
                ),
                fault,
            });
        }
        report.seeds_tested += 1;
        report.total_deliveries += cluster.deliveries;
        report.invariant_checks += cluster.checks;
        report.final_checks += final_checks;
        report.unchecked_seeds += usize::from(cluster.checks == 0 && final_checks == 0);
        let stop_reason = if report.failure.is_some() {
            "fault"
        } else if out_of_steps {
            report.out_of_steps_seeds += 1;
            "out_of_steps"
        } else if cluster.in_flight.is_empty() {
            "quiescent"
        } else {
            report.step_limit_seeds += 1;
            "step_limit"
        };
        if report.failure.is_some() || idx + 1 == count {
            // With only an upper bound, a no-delivery snapshot is diagnostic.
            // It is not a delivery and contributes no invariant check.
            let final_sum = if report.failure.is_none()
                && cluster.checks == 0
                && final_checks == 0
                && has_expected
            {
                match measure_cluster_sum(&mut cluster.nodes) {
                    Ok(sum) => Some(sum),
                    Err(Stop::OutOfSteps) => None,
                    Err(Stop::Fault(fault) | Stop::NotSimulated(fault)) => return Err(fault),
                }
            } else {
                cluster.last_sum
            };
            report.last_run = Some(ClusterRun {
                replay_seed: replay_seed(),
                stop_reason,
                pending_messages: cluster.in_flight.len(),
                deliveries: cluster.deliveries,
                invariant_checks: cluster.checks,
                final_checks,
                expected_final_sum,
                expected_sum,
                final_sum,
            });
            break;
        }
    }
    if report.failure.is_none()
        && (report.invariant_checks > 0 || report.final_checks > 0)
        && report.step_limit_seeds == 0
        && report.out_of_steps_seeds == 0
    {
        report.status = "CLUSTER_VERIFIED".into();
    }
    Ok(report)
}

fn measure_cluster_sum(nodes: &mut [Interpreter]) -> Result<u128, Stop> {
    // A saturated u64 total would hide a violation when the target is u64::MAX.
    let mut sum = 0u128;
    for (nid, node) in nodes.iter_mut().enumerate() {
        let mut args = [Value::U64(nid as u64)];
        match node.call_fn("node_metric", &mut args) {
            Ok(Value::U64(v)) => sum += u128::from(v),
            Ok(_) => {
                let fault = format!("node_metric on node {nid} must return u64");
                return Err(Stop::Fault(fault));
            }
            Err(fault) => {
                let call = format!("node_metric failed on node {nid}");
                return Err(Stop::of(call, fault));
            }
        }
    }
    Ok(sum)
}

/// Preserve the failure phase and fault. A final assertion requires a drained queue.
fn shrink_cluster_trace(
    m: &Module,
    num_nodes: usize,
    seed: u64,
    expected_sum: Option<u64>,
    expected_final_sum: Option<u64>,
    mut trace: Vec<Step>,
    expected_fault: &str,
) -> Vec<ClusterEvent> {
    let same = |stop: Stop| matches!(stop, Stop::Fault(fault) if fault == expected_fault);
    let replay = |steps: &[Step]| {
        let Ok(mut cluster) = Cluster::new(m, num_nodes, seed, expected_sum) else {
            return false;
        };
        for (i, step) in steps.iter().enumerate() {
            let Some(pick) = cluster.in_flight.iter().position(|msg| msg == &step.msg) else {
                return false;
            };
            if let Err(stop) = cluster.apply(pick, step.action) {
                return expected_final_sum.is_none() && i + 1 == steps.len() && same(stop);
            }
        }
        cluster.in_flight.is_empty()
            && expected_final_sum.is_some_and(|target| cluster.check_final(target).is_err_and(same))
    };

    // Removing drops leaves extra messages in flight. Never synthesize a
    // missing message to compensate for a removed delivery.
    let mut no_drops = trace.clone();
    no_drops.retain(|step| step.action != Action::Drop);
    if no_drops.len() < trace.len() && replay(&no_drops) {
        trace = no_drops;
    }
    for _ in 0..4 {
        let before = trace.len();
        let mut i = 0;
        while i + usize::from(expected_final_sum.is_none()) < trace.len() {
            let removed = trace.remove(i);
            if !replay(&trace) {
                trace.insert(i, removed);
                i += 1;
            }
        }
        if trace.len() == before {
            break;
        }
    }
    trace.into_iter().map(Step::into_event).collect()
}

pub fn render_cluster_sim_human(rep: &ClusterSimReport) -> String {
    let mut out = format!(
        "=== Axiom Deterministic Distributed Cluster Simulator: module `{}` ===\n",
        rep.module_name
    );
    out.push_str(&format!(
        "  Topology: {} nodes | Seeds tested: {} | Deliveries: {} | Faults injected: {} drops, {} duplicates\n",
        rep.nodes, rep.seeds_tested, rep.total_deliveries, rep.total_drops, rep.total_duplicates
    ));
    out.push_str(&format!(
        "  Sum upper-bound checks: {} | Final checks: {} | Unchecked seeds: {} | Step limit reached: {}\n",
        rep.invariant_checks, rep.final_checks, rep.unchecked_seeds, rep.step_limit_seeds
    ));
    if let Some(last) = &rep.last_run {
        if let Some(target) = last.expected_final_sum {
            out.push_str(&format!("  Exact final target: {target}\n"));
        }
        out.push_str(&format!(
            "  Last run: {} | Pending: {} | Final sum: {} | Upper bound: {} ({})\n",
            last.stop_reason,
            last.pending_messages,
            last.final_sum
                .map_or_else(|| "unavailable".into(), |n| n.to_string()),
            last.expected_sum
                .map_or_else(|| "none".into(), |n| n.to_string()),
            last.replay_seed
        ));
    }
    if let Some(ref f) = rep.failure {
        out.push_str(&format!("  ✗ CLUSTER_BUG_FOUND ({})\n", f.replay_seed));
        out.push_str(&format!("    fault: {}\n", f.fault));
        out.push_str(&format!(
            "    shrunk schedule ({} steps, shrunk from {}):\n",
            f.shrunk_trace.len(),
            f.original_steps
        ));
        for (i, ev) in f.shrunk_trace.iter().enumerate() {
            out.push_str(&format!("      Step {}: {}\n", i + 1, ev.display()));
        }
    } else if rep.out_of_steps_seeds > 0 {
        out.push_str(&format!(
            "  CLUSTER_INCONCLUSIVE: a call used up the steps of the interpreter in {} seeds.\n",
            rep.out_of_steps_seeds
        ));
    } else if rep.step_limit_seeds > 0 {
        out.push_str("  CLUSTER_INCONCLUSIVE: messages remained at the step limit.\n");
    } else if rep.invariant_checks == 0 && rep.final_checks == 0 {
        out.push_str("  CLUSTER_INCONCLUSIVE: no sum check ran.\n");
    } else {
        out.push_str("  CLUSTER_VERIFIED: no violation in the observed checks.\n");
    }
    out
}

pub fn render_cluster_sim_json(rep: &ClusterSimReport) -> String {
    let fail_json = match &rep.failure {
        Some(f) => {
            let steps: Vec<String> = f.shrunk_trace.iter().map(|e| e.display()).collect();
            format!(
                "{{\"replay_seed\": {}, \"fault\": {}, \"original_steps\": {}, \"shrunk_steps\": {}}}",
                json::esc(&f.replay_seed),
                json::esc(&f.fault),
                f.original_steps,
                json::str_array(&steps)
            )
        }
        None => "null".into(),
    };
    format!(
        "{{\n  \"module\": {},\n  \"status\": {},\n  \"nodes\": {},\n  \"seeds_tested\": {},\n  \"total_deliveries\": {},\n  \"total_drops\": {},\n  \"total_duplicates\": {},\n  \"invariant_checks\": {},\n  \"final_checks\": {},\n  \"unchecked_seeds\": {},\n  \"step_limit_seeds\": {},\n  \"out_of_steps_seeds\": {},\n  \"last_run\": {},\n  \"failure\": {}\n}}",
        json::esc(&rep.module_name),
        json::esc(&rep.status),
        rep.nodes,
        rep.seeds_tested,
        rep.total_deliveries,
        rep.total_drops,
        rep.total_duplicates,
        rep.invariant_checks,
        rep.final_checks,
        rep.unchecked_seeds,
        rep.step_limit_seeds,
        rep.out_of_steps_seeds,
        serde_json::to_string(&rep.last_run).expect("serialize cluster outcome"),
        fail_json
    )
}
