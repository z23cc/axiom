//! Explicit-state AG safe and AF goal for a standalone, pure Axiom module.
use axiom::ast::{Item, Module, ParamMode, TypeExpr};
use axiom::runtime::{Interpreter, Value};
use axiom::sha256::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub states: usize,
    pub probes: usize,
    pub steps_per_call: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            states: 10_000,
            probes: 100_000,
            steps_per_call: 10_000,
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Violation {
    Invariant,
    Deadlock,
    Cycle { loop_start: usize },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Trace {
    pub states: Vec<u64>,
    pub actions: Vec<u64>,
    #[serde(flatten)]
    pub violation: Violation,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Holds,
    Counterexample,
    Inconclusive,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub source_sha256: String,
    pub limits: Limits,
    pub status: Status,
    pub exhaustive: bool,
    pub states: usize,
    pub probes: usize,
    pub transitions: usize,
    pub witness: Option<Trace>,
    pub reason: Option<String>,
}

pub struct Model {
    module: Module,
    digest: String,
    limits: Limits,
}

impl Model {
    pub fn parse(source: &str, limits: Limits) -> Result<Self, String> {
        let module = axiom::parser::parse_module(source).map_err(|e| e.message)?;
        if !module.imports.is_empty() || !module.pure_modules.contains(&module.name) {
            return Err("expected a standalone pure module".into());
        }
        let check = axiom::check::check_module(&module);
        if let Some(d) = check.diagnostics.iter().find(|d| d.severity == "ERROR") {
            return Err(format!("{}: {}", d.code, d.message));
        }
        if check.stopped || !check.holes.is_empty() {
            return Err("model must be complete".into());
        }
        for (name, arity, result) in [
            ("initial", 0, TypeExpr::U64),
            ("action_count", 0, TypeExpr::U64),
            ("enabled", 2, TypeExpr::Bool),
            ("transition", 2, TypeExpr::U64),
            ("safe", 1, TypeExpr::Bool),
            ("goal", 1, TypeExpr::Bool),
        ] {
            if !module.items.iter().any(|item| {
                matches!(item, Item::Fn(f)
                if f.name == name && f.params.len() == arity && f.ret_ty == result
                && f.params.iter().all(|p| p.ty == TypeExpr::U64 && p.mode == ParamMode::Read)
                && f.type_params.is_empty() && f.uses.is_empty() && f.fails.is_empty())
            }) {
                return Err(format!("missing or invalid model function: {name}"));
            }
        }
        Ok(Self {
            module,
            digest: sha256_hex(source.as_bytes()),
            limits,
        })
    }

    fn call(&self, name: &str, args: &[u64]) -> Result<Value, String> {
        // No world, memo table or heap survives a query.
        let mut vm = Interpreter::new(&self.module, 0);
        vm.world.max_steps = self.limits.steps_per_call;
        let mut values: Vec<_> = args.iter().copied().map(Value::U64).collect();
        vm.call_fn(name, &mut values)
            .map_err(|e| format!("{name}{args:?}: {}", e.display()))
    }

    fn number(&self, name: &str, args: &[u64]) -> Result<u64, String> {
        match self.call(name, args)? {
            Value::U64(n) => Ok(n),
            _ => Err(format!("{name}: expected u64")),
        }
    }

    fn predicate(&self, name: &str, args: &[u64]) -> Result<bool, String> {
        self.call(name, args)?
            .as_bool()
            .ok_or_else(|| format!("{name}: expected bool"))
    }

    fn enabled(&self, probes: &mut usize, state: u64, action: u64) -> Result<bool, String> {
        if *probes >= self.limits.probes {
            return Err("probe limit".into());
        }
        *probes += 1;
        self.predicate("enabled", &[state, action])
    }

    pub fn check(&self) -> Report {
        let mut report = Report {
            source_sha256: self.digest.clone(),
            limits: self.limits,
            status: Status::Inconclusive,
            exhaustive: false,
            states: 0,
            probes: 0,
            transitions: 0,
            witness: None,
            reason: None,
        };
        match self.explore(&mut report) {
            Err(reason) => report.reason = Some(reason),
            Ok(Some(witness)) => {
                report.status = Status::Counterexample;
                report.witness = Some(witness);
            }
            Ok(None) => report.status = Status::Holds,
        }
        report
    }

    fn explore(&self, report: &mut Report) -> Result<Option<Trace>, String> {
        if self.limits.states == 0 {
            return Err("state limit".into());
        }
        let initial = self.number("initial", &[])?;
        let mut graph = vec![Node::new(initial, None)];
        let mut ids = BTreeMap::from([(initial, 0)]);
        report.states = 1;
        let count = self.number("action_count", &[])?;
        // Discovery order is a FIFO queue. Never stop exploring at a goal:
        // the invariant must also hold on all of its successors.
        let mut i = 0;
        while i < graph.len() {
            let state = graph[i].state;
            if !self.predicate("safe", &[state])? {
                return Ok(Some(invariant_trace(&graph, i)));
            }
            graph[i].goal = self.predicate("goal", &[state])?;
            for action in 0..count {
                if !self.enabled(&mut report.probes, state, action)? {
                    continue;
                }
                let next = self.number("transition", &[state, action])?;
                let target = if let Some(&id) = ids.get(&next) {
                    id
                } else {
                    if graph.len() == self.limits.states {
                        return Err("state limit".into());
                    }
                    let id = graph.len();
                    ids.insert(next, id);
                    graph.push(Node::new(next, Some((i, action))));
                    report.states += 1;
                    id
                };
                graph[i].edges.push((action, target));
                report.transitions += 1;
            }
            i += 1;
        }
        report.exhaustive = true;
        Ok(eventuality_trace(&graph))
    }

    /// Check just the claimed path against this model, ignoring search statistics.
    pub fn replay(&self, report: &Report) -> Result<(), String> {
        if report.source_sha256 != self.digest || report.status != Status::Counterexample {
            return Err("expected a counterexample for this source".into());
        }
        let trace = report.witness.as_ref().ok_or("missing witness")?;
        let states = &trace.states;
        if states.len() != trace.actions.len() + 1 || states[0] != self.number("initial", &[])? {
            return Err("invalid initial state or path length".into());
        }
        let count = self.number("action_count", &[])?;
        let mut seen = BTreeSet::new();
        let mut probes = 0;
        for (i, &state) in states.iter().enumerate() {
            seen.insert(state);
            if seen.len() > self.limits.states {
                return Err("state limit".into());
            }
            if trace.violation != Violation::Invariant && self.predicate("goal", &[state])? {
                return Err("path visits goal".into());
            }
            if let Some(&action) = trace.actions.get(i) {
                if action >= count
                    || !self.enabled(&mut probes, state, action)?
                    || self.number("transition", &[state, action])? != states[i + 1]
                {
                    return Err(format!("invalid edge {i}"));
                }
            }
        }
        let last = *states.last().unwrap();
        match trace.violation {
            Violation::Invariant => {
                if self.predicate("safe", &[last])? {
                    return Err("final state is safe".into());
                }
            }
            Violation::Deadlock => {
                for action in 0..count {
                    if self.enabled(&mut probes, last, action)? {
                        return Err("final state has a successor".into());
                    }
                }
            }
            Violation::Cycle { loop_start } => {
                if loop_start >= trace.actions.len() || states[loop_start] != last {
                    return Err("expected a nonempty closed cycle".into());
                }
            }
        }
        Ok(())
    }
}

struct Node {
    state: u64,
    parent: Option<(usize, u64)>,
    edges: Vec<(u64, usize)>,
    goal: bool,
}

impl Node {
    fn new(state: u64, parent: Option<(usize, u64)>) -> Self {
        Self {
            state,
            parent,
            edges: Vec::new(),
            goal: false,
        }
    }
}

fn invariant_trace(graph: &[Node], mut i: usize) -> Trace {
    let mut states = vec![graph[i].state];
    let mut actions = Vec::new();
    while let Some((parent, action)) = graph[i].parent {
        states.push(graph[parent].state);
        actions.push(action);
        i = parent;
    }
    states.reverse();
    actions.reverse();
    Trace {
        states,
        actions,
        violation: Violation::Invariant,
    }
}

// Iterative DFS from the initial state, never crossing a goal. A shared
// descendant is a cycle only if it is still on the current path.
fn eventuality_trace(graph: &[Node]) -> Option<Trace> {
    if graph[0].goal {
        return None;
    }
    let mut active = vec![None; graph.len()];
    let mut done = vec![false; graph.len()];
    let mut stack = vec![(0, 0)];
    active[0] = Some(0);
    let mut states = vec![graph[0].state];
    let mut actions = Vec::new();
    while let Some((id, cursor)) = stack.last_mut() {
        let edges = &graph[*id].edges;
        if edges.is_empty() {
            return Some(Trace {
                states,
                actions,
                violation: Violation::Deadlock,
            });
        }
        let Some(&(action, next)) = edges.get(*cursor) else {
            active[*id] = None;
            done[*id] = true;
            stack.pop();
            states.pop();
            actions.pop();
            continue;
        };
        *cursor += 1;
        if graph[next].goal || done[next] {
            continue;
        }
        states.push(graph[next].state);
        actions.push(action);
        if let Some(loop_start) = active[next] {
            return Some(Trace {
                states,
                actions,
                violation: Violation::Cycle { loop_start },
            });
        }
        active[next] = Some(stack.len());
        stack.push((next, 0));
    }
    None
}
