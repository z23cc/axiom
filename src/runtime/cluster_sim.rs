//! Deterministic distributed simulation with replayable network choices.
//! Both the original schedule and shrink candidates run through the same
//! message queue. A delivery is only possible after its matching send.

use crate::ast::*;
use crate::json;
use crate::runtime::{Interpreter, NetMessage, Value, VirtualWorld};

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

#[derive(Debug, Clone)]
pub struct ClusterSimReport {
    pub module_name: String,
    pub status: String, // "CLUSTER_VERIFIED" | "CLUSTER_BUG_FOUND"
    pub nodes: usize,
    pub seeds_tested: usize,
    pub total_deliveries: usize,
    pub total_drops: usize,
    pub total_duplicates: usize,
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
        self.fixed_seed = Some(super::sim::parse_sim_seed(seed)?);
        if let Some(settings) = settings {
            let mut fields = settings.split('/');
            self.num_nodes = fields
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or("invalid replay node count")?;
            self.drop_pct = fields
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or("invalid replay drop percentage")?;
            self.dup_pct = fields
                .next()
                .and_then(|s| s.parse().ok())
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

struct Cluster<'a> {
    nodes: Vec<Interpreter<'a>>,
    in_flight: Vec<NetMessage>,
    expected_sum: Option<u64>,
    deliveries: usize,
}

impl<'a> Cluster<'a> {
    fn new(
        m: &'a Module,
        count: usize,
        seed: u64,
        expected_sum: Option<u64>,
    ) -> Result<Self, String> {
        let mut nodes = Vec::with_capacity(count);
        let mut in_flight = Vec::new();
        for id in 0..count as u64 {
            let mut node = Interpreter::new(m, seed.wrapping_add((id + 1) * 7919));
            node.world.node_id = id;
            let mut args = [Value::U64(id), Value::U64(count as u64)];
            node.call_fn("on_init", &mut args)
                .map_err(|e| format!("on_init failed on node {id}: {}", e.display()))?;
            in_flight.append(&mut node.world.outbox);
            nodes.push(node);
        }
        Ok(Self {
            nodes,
            in_flight,
            expected_sum,
            deliveries: 0,
        })
    }

    fn apply(&mut self, pick: usize, action: Action) -> Result<(), String> {
        let msg = if action == Action::Duplicate {
            self.in_flight[pick].clone()
        } else {
            self.in_flight.remove(pick)
        };
        if action == Action::Drop {
            return Ok(());
        }
        if let Some(node) = self.nodes.get_mut(msg.dst as usize) {
            let mut args = [msg.dst, msg.src, msg.kind, msg.payload, msg.msg_id].map(Value::U64);
            node.call_fn("on_message", &mut args)
                .map_err(|fault| format!("node {} fault: {}", msg.dst, fault.display()))?;
            self.in_flight.append(&mut node.world.outbox);
            self.deliveries += 1;
        }
        if let Some(exp) = self.expected_sum {
            let actual = measure_cluster_sum(&mut self.nodes);
            if actual > exp {
                return Err(format!(
                    "GLOBAL CONSERVATION VIOLATED: cluster sum {actual} > expected {exp} (duplicate/non-idempotent credit!)"
                ));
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

    let count = if cfg.fixed_seed.is_some() {
        1
    } else {
        cfg.seeds
    };
    let mut total_deliveries = 0usize;
    let mut total_drops = 0usize;
    let mut total_duplicates = 0usize;

    for idx in 0..count {
        let seed = cfg.fixed_seed.unwrap_or_else(|| {
            0xC105_7E00_0001u64.wrapping_add((idx as u64).wrapping_mul(0x9E3779B97F4A7C15))
        });
        let mut net_rng = VirtualWorld::new(seed);
        // Compute expected global conservation target if provided
        let expected_sum: Option<u64> = if has_expected {
            let mut probe = Interpreter::new(m, seed);
            let mut a = vec![Value::U64(cfg.num_nodes as u64)];
            match probe.call_fn("expected_cluster_sum", &mut a) {
                Ok(Value::U64(v)) => Some(v),
                _ => None,
            }
        } else {
            None
        };

        let mut cluster = Cluster::new(m, cfg.num_nodes, seed, expected_sum)?;
        let mut trace = Vec::new();
        for _tick in 0..80 {
            if cluster.in_flight.is_empty() {
                break;
            }
            let pick = (net_rng.next_u64() as usize) % cluster.in_flight.len();
            let roll = net_rng.next_u64() % 100;
            let action = if roll < cfg.drop_pct {
                total_drops += 1;
                Action::Drop
            } else if roll < cfg.drop_pct.saturating_add(cfg.dup_pct) {
                total_duplicates += 1;
                Action::Duplicate
            } else {
                Action::Deliver
            };

            let msg = cluster.in_flight[pick].clone();
            trace.push(Step { action, msg });
            if let Err(fault) = cluster.apply(pick, action) {
                let original_steps = trace.len();
                let shrunk_trace =
                    shrink_cluster_trace(m, cfg.num_nodes, seed, expected_sum, trace, &fault);
                return Ok(ClusterSimReport {
                    module_name: m.name.clone(),
                    status: "CLUSTER_BUG_FOUND".into(),
                    nodes: cfg.num_nodes,
                    seeds_tested: idx + 1,
                    total_deliveries: total_deliveries + cluster.deliveries,
                    total_drops,
                    total_duplicates,
                    failure: Some(ClusterFailure {
                        replay_seed: format!(
                            "sim://cluster:0x{seed:016x}/{}/{}/{}",
                            cfg.num_nodes, cfg.drop_pct, cfg.dup_pct
                        ),
                        fault,
                        original_steps,
                        shrunk_trace,
                    }),
                });
            }
        }
        total_deliveries += cluster.deliveries;
    }

    Ok(ClusterSimReport {
        module_name: m.name.clone(),
        status: "CLUSTER_VERIFIED".into(),
        nodes: cfg.num_nodes,
        seeds_tested: count,
        total_deliveries,
        total_drops,
        total_duplicates,
        failure: None,
    })
}

fn measure_cluster_sum(nodes: &mut [Interpreter]) -> u64 {
    let mut sum = 0u64;
    for (nid, node) in nodes.iter_mut().enumerate() {
        let mut args = vec![Value::U64(nid as u64)];
        if let Ok(Value::U64(v)) = node.call_fn("node_metric", &mut args) {
            sum = sum.saturating_add(v);
        }
    }
    sum
}

/// Keep the terminal event. Any earlier failure, different fault, or event
/// with no corresponding message in flight invalidates a candidate prefix.
fn shrink_cluster_trace(
    m: &Module,
    num_nodes: usize,
    seed: u64,
    expected_sum: Option<u64>,
    mut trace: Vec<Step>,
    expected_fault: &str,
) -> Vec<ClusterEvent> {
    let replay = |steps: &[Step]| {
        let Ok(mut cluster) = Cluster::new(m, num_nodes, seed, expected_sum) else {
            return false;
        };
        for (i, step) in steps.iter().enumerate() {
            let Some(pick) = cluster.in_flight.iter().position(|msg| msg == &step.msg) else {
                return false;
            };
            if let Err(fault) = cluster.apply(pick, step.action) {
                return i + 1 == steps.len() && fault == expected_fault;
            }
        }
        false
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
        while i + 1 < trace.len() {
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
    if let Some(ref f) = rep.failure {
        out.push_str(&format!("  ✗ CLUSTER_BUG_FOUND ({})\n", f.replay_seed));
        out.push_str(&format!("    fault: {}\n", f.fault));
        out.push_str(&format!(
            "    minimal shrunk schedule ({} steps, shrunk from {}):\n",
            f.shrunk_trace.len(),
            f.original_steps
        ));
        for (i, ev) in f.shrunk_trace.iter().enumerate() {
            out.push_str(&format!("      Step {}: {}\n", i + 1, ev.display()));
        }
    } else {
        out.push_str(
            "  ◉ Cluster-Verified: 0 global invariant violations across all chaotic schedules!\n",
        );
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
        "{{\n  \"module\": {},\n  \"status\": {},\n  \"nodes\": {},\n  \"seeds_tested\": {},\n  \"total_deliveries\": {},\n  \"total_drops\": {},\n  \"total_duplicates\": {},\n  \"failure\": {}\n}}",
        json::esc(&rep.module_name),
        json::esc(&rep.status),
        rep.nodes,
        rep.seeds_tested,
        rep.total_deliveries,
        rep.total_drops,
        rep.total_duplicates,
        fail_json
    )
}
