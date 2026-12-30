//! Opt-in observation of the first unfinished expression in each execution.
//! Execution still stops at that expression. No sentinel value can affect a later branch.

use super::*;
use crate::check::TypedHoleInfo;
use crate::opt::unique_names::{nth_renamed, source_name};
use serde::Serialize;

const MAX_STEPS: usize = 10_000;
const MAX_DEPTH: usize = 64;
const MAX_PATH: usize = 64;

#[derive(Clone, Serialize)]
pub(crate) struct Frame {
    #[serde(rename = "fn")]
    pub name: String,
    pub call: usize,
}

#[derive(Serialize)]
pub(crate) struct Decision {
    #[serde(flatten)]
    pub frame: Frame,
    pub line: usize,
    pub col: usize,
    pub condition: String,
    pub taken: bool,
}

#[derive(Serialize)]
pub(crate) struct Hit {
    pub id: String,
    #[serde(rename = "fn")]
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub values: BTreeMap<String, String>,
    pub stack: Vec<Frame>,
    pub path: VecDeque<Decision>,
    pub path_truncated: bool,
}

#[derive(Serialize)]
pub(crate) struct Sample {
    pub entry: String,
    pub status: &'static str,
    pub steps: usize,
    pub hit: Option<Hit>,
    pub fault: Option<String>,
}

pub(super) struct Probe<'a> {
    holes: &'a [TypedHoleInfo],
    calls: usize,
    stack: Vec<Frame>,
    path: VecDeque<Decision>,
    path_truncated: bool,
    hit: Option<Hit>,
}

/// The value that the program calls `name`: the one of the last variable with this name. A block
/// takes its variables with it when it ends.
fn visible<'v>(env: &'v BTreeMap<String, Value>, name: &str) -> Option<&'v Value> {
    let same = env.iter().filter(|(key, _)| source_name(key) == name);
    same.max_by_key(|(key, _)| nth_renamed(key))
        .map(|(_, value)| value)
}

pub(super) fn unsupported(op: &str) -> RuntimeFault {
    RuntimeFault::RuntimeError(format!("live holes do not execute {op}"))
}

// The execution IR erases labels. Only display the scalar and plain record
// types we can account for in the original module, including every nested
// field. A container handle by itself would not describe its contents.
fn observable(module: &Module, ty: &str, v: &Value) -> bool {
    match v {
        Value::U64(_)
        | Value::I64(_)
        | Value::Bool(_)
        | Value::F64(_)
        | Value::Str(_)
        | Value::Unit => matches!(ty, "u64" | "i64" | "bool" | "f64" | "str" | "unit"),
        Value::Struct(name, fields) if name == ty => module.items.iter().any(|item| {
            let Item::Struct(s) = item else { return false };
            s.name == *name
                && s.type_params.is_empty()
                && fields.len() == s.fields.len()
                && s.fields.iter().all(|field| {
                    fields
                        .get(&field.name)
                        .is_some_and(|v| observable(module, &field.ty.display(), v))
                })
        }),
        _ => false,
    }
}

impl Probe<'_> {
    pub(super) fn enter(&mut self, name: &str) -> Result<(), RuntimeFault> {
        if self.stack.len() == MAX_DEPTH {
            return Err(RuntimeFault::RuntimeError(
                "live hole call depth exceeded".into(),
            ));
        }
        self.calls += 1;
        self.stack.push(Frame {
            name: name.to_owned(),
            call: self.calls,
        });
        Ok(())
    }

    pub(super) fn leave(&mut self) {
        self.stack.pop();
    }

    pub(super) fn decision(&mut self, span: Span, condition: String, taken: bool) {
        if self.path.len() == MAX_PATH {
            self.path.pop_front();
            self.path_truncated = true;
        }
        self.path.push_back(Decision {
            frame: self.stack.last().unwrap().clone(),
            line: span.line,
            col: span.col,
            condition,
            taken,
        });
    }

    pub(super) fn capture(
        &mut self,
        module: &Module,
        span: Span,
        env: &BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        let name = &self.stack.last().unwrap().name;
        // Names can repeat or be omitted. Use the checker's exact location and
        // scope, excluding moved bindings and temporaries added during lowering.
        let hole = self
            .holes
            .iter()
            .find(|h| h.fn_name == *name && h.line == span.line && h.col == span.col)
            .ok_or_else(|| {
                RuntimeFault::RuntimeError("no static hole at the current location".into())
            })?;
        let values = hole
            .in_scope
            .iter()
            .filter_map(|(k, _, ty)| {
                let v = visible(env, k)?;
                let text = if !observable(module, ty, v) {
                    "<redacted>".to_owned()
                } else {
                    v.display()
                };
                Some((k.clone(), text))
            })
            .collect();
        self.hit = Some(Hit {
            id: hole.id.clone(),
            name: name.clone(),
            line: span.line,
            col: span.col,
            values,
            stack: self.stack.clone(),
            path: std::mem::take(&mut self.path),
            path_truncated: self.path_truncated,
        });
        Ok(())
    }
}

pub(crate) enum Entry<'a> {
    Test(&'a TestDef),
    Function(&'a str, Vec<Value>),
}

/// Share the lowered definitions across a batch. Each sample starts with
/// an independent deterministic world and memo table.
pub(crate) fn run(
    module: &Module,
    holes: &[TypedHoleInfo],
    entries: Vec<Entry<'_>>,
) -> Vec<Sample> {
    let mut vm = Interpreter::new(module, 0);
    entries
        .into_iter()
        .map(|entry| observe(&mut vm, holes, entry))
        .collect()
}

fn observe<'a>(vm: &mut Interpreter<'a>, holes: &'a [TypedHoleInfo], entry: Entry<'_>) -> Sample {
    vm.world = VirtualWorld::new(0);
    vm.world.max_steps = MAX_STEPS;
    vm.memo_cache.clear();
    vm.probe = Some(Box::new(Probe {
        holes,
        calls: 0,
        stack: Vec::new(),
        path: VecDeque::new(),
        path_truncated: false,
        hit: None,
    }));
    let (entry, result) = match entry {
        Entry::Test(t) => {
            let name = format!("test::{}", t.name);
            vm.probe.as_mut().unwrap().enter(&name).unwrap();
            (name, vm.run_test(t))
        }
        Entry::Function(name, mut args) => {
            (name.to_owned(), vm.call_fn(name, &mut args).map(|_| ()))
        }
    };
    let hit = vm.probe.take().unwrap().hit;
    let (status, fault) = match result {
        _ if hit.is_some() => ("reached", None),
        Ok(()) => ("completed", None),
        Err(e) => ("fault", Some(e.display())),
    };
    Sample {
        entry,
        status,
        // tick() counts the attempted step that exhausted the budget.
        steps: vm.world.steps.min(MAX_STEPS),
        hit,
        fault,
    }
}
