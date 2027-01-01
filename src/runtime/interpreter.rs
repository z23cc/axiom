use super::Coverage;
use crate::ast::*;
use crate::fmt;
use crate::opt::generic_types::written_types;
use crate::opt::mono::{Target, lower_with_drops};
use crate::smt::index::Node;
use crate::stdlib::ForeignPtr;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{CStr, c_void};
use std::sync::Arc;

mod closures;
mod expr;
mod gpu;
mod input;
mod int_ty;
pub(crate) mod live;
mod measure;
mod memory;
mod methods;
mod olds;
mod ordered_map;
mod outside;
mod pipeline;
mod sandbox;
mod stmt;
mod tasks;
mod tensor;
mod text;
mod vector;
use int_ty::{eval_bitwise, keep_int_ty, same_int_ty};
pub(crate) use memory::checked;
use memory::{Container, Owners};
pub use ordered_map::OrderedMap;
use outside::Outside;
pub(crate) use tasks::ThreadWork;
use tasks::{Program, Stack, Tasks};
pub use text::Text;
use vector::arg_u64;
pub use vector::{Elem, Vector};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(Text),
    Unit,
    Key(String, u64),
    VecHandle(usize),
    MapHandle(usize),
    ChanHandle(usize),
    StrBufHandle(usize),
    TensorPtr(usize),
    FnRef(String),
    Ptr(Arc<ForeignPtr>),
    Struct(String, BTreeMap<String, Value>),
    Variant(String, String, BTreeMap<String, Value>),
    /// It is shared: each closure keeps the closures that were made before it.
    ClosureVal(Arc<Closure>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Closure {
    params: Vec<String>,
    body: Box<Expr>,
    captured: Scope,
    /// The types of the parameters and of the result, from the place that holds the closure.
    ty: Option<(Vec<TypeExpr>, TypeExpr)>,
}

impl Value {
    pub fn display(&self) -> String {
        match self {
            Value::U64(v) => v.to_string(),
            Value::I64(v) => v.to_string(),
            Value::F64(v) => crate::backend::jit_rt::format_f64(*v),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => format!("\"{}\"", s),
            Value::Unit => "()".into(),
            Value::Key(t, id) => format!("Key<{}>#{}", t, id),
            Value::VecHandle(id) => format!("Vec#{}", id),
            Value::MapHandle(id) => format!("Map#{}", id),
            Value::ChanHandle(id) => format!("Channel#{}", id),
            Value::StrBufHandle(id) => format!("StrBuf#{}", id),
            Value::TensorPtr(p) => format!("Tensor@0x{:x}", p),
            Value::Ptr(_) => "Ptr".into(),
            Value::FnRef(name) => format!("fn@{name}"),
            Value::Struct(n, fs) => {
                let parts: Vec<String> = fs
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.display()))
                    .collect();
                format!("{} {{ {} }}", written_types(n), parts.join(", "))
            }
            Value::Variant(ts, v, fs) => {
                let parts: Vec<String> = fs
                    .iter()
                    .map(|(k, val)| format!("{}: {}", k, val.display()))
                    .collect();
                format!("{}.{} {{ {} }}", written_types(ts), v, parts.join(", "))
            }
            Value::ClosureVal(f) => format!("|{}| <closure>", f.params.join(", ")),
        }
    }

    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Value::U64(v) => Some(*v as i128),
            Value::I64(v) => Some(*v as i128),
            Value::Key(_, id) => Some(*id as i128),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F64(v) => Some(*v),
            Value::U64(v) => Some(*v as f64),
            Value::I64(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// The key of a map entry. Its kind comes from the value and not from the type of the map, which
/// `let m: Map<str, u64> = Map.new()` does not name where it makes the map.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    Int(u64),
    Str(Text),
}

impl MapKey {
    fn new(key: Value) -> Result<Self, RuntimeFault> {
        match key {
            Value::U64(n) | Value::Key(_, n) => Ok(MapKey::Int(n)),
            Value::I64(n) => Ok(MapKey::Int(n as u64)),
            Value::Bool(b) => Ok(MapKey::Int(b.into())),
            Value::Str(s) => Ok(MapKey::Str(s)),
            other => Err(RuntimeFault::RuntimeError(format!(
                "{} cannot be the key of a Map",
                other.display()
            ))),
        }
    }
}

#[derive(Debug, Clone)]
pub enum RuntimeFault {
    Overflow(String),
    Underflow(String),
    DivByZero(String),
    RequiresViolated(String),
    EnsuresViolated(String),
    InvariantViolated(String),
    DecreasesViolated(String),
    AssertionFailed(String),
    DeclaredFail(String, Option<String>),
    RuntimeError(String),
    /// Not a failure: the steps were used up.
    StepLimitExceeded,
    /// Not a failure: the program does something that a simulation cannot do.
    NotSimulated(&'static str),
    /// Not a failure: `Interpreter::refusing` does not let the run call this.
    Refused(String),
    /// Not a failure: the program ended itself with this exit code.
    Exit(u64),
    /// Not a failure: a `return` inside an expression, on its way to the enclosing block.
    /// The interpreter never hands it to a caller.
    ReturnFromExpr(Box<Value>),
    /// The same for a `break` or a `continue`.
    BreakFromExpr,
    ContinueFromExpr,
    /// Not a failure: the end of a task that waits for a message when the program ends.
    ProgramEnded,
}

impl RuntimeFault {
    /// Whether the run says nothing about the program.
    pub fn is_inconclusive(&self) -> bool {
        matches!(
            self,
            RuntimeFault::StepLimitExceeded
                | RuntimeFault::NotSimulated(_)
                | RuntimeFault::Refused(_)
        )
    }

    pub fn display(&self) -> String {
        match self {
            RuntimeFault::Overflow(s) => format!("overflow: {}", s),
            RuntimeFault::Underflow(s) => format!("underflow: {}", s),
            RuntimeFault::DivByZero(s) => format!("div_by_zero: {}", s),
            RuntimeFault::RequiresViolated(s) => format!("requires violated: {}", s),
            RuntimeFault::EnsuresViolated(s) => format!("ensures violated: {}", s),
            RuntimeFault::InvariantViolated(s) => format!("invariant violated: {}", s),
            RuntimeFault::DecreasesViolated(s) => format!("decreases violated: {}", s),
            RuntimeFault::AssertionFailed(s) => format!("assertion failed: {}", s),
            RuntimeFault::DeclaredFail(e, m) => match m {
                Some(msg) => format!("fail {}({})", e, msg),
                None => format!("fail {}", e),
            },
            RuntimeFault::RuntimeError(s) => format!("runtime error: {}", s),
            RuntimeFault::StepLimitExceeded => "deterministic step fuel exhausted".into(),
            RuntimeFault::NotSimulated(what) => format!("a simulation has no {what}"),
            RuntimeFault::Refused(what) => format!("it calls {what}"),
            RuntimeFault::Exit(code) => format!("the program ended itself with exit code {code}"),
            RuntimeFault::ReturnFromExpr(v) => format!("return {}", v.display()),
            RuntimeFault::BreakFromExpr => "break".into(),
            RuntimeFault::ContinueFromExpr => "continue".into(),
            RuntimeFault::ProgramEnded => "the program has ended".into(),
        }
    }
}

/// How a call from outside the program ended.
#[derive(Debug, Clone)]
pub enum Outcome {
    Value(Value),
    /// The arguments do not meet the `requires` of the called function, so its body did not run.
    Rejected(RuntimeFault),
    Fault(RuntimeFault),
    /// This says nothing about the program.
    Inconclusive(RuntimeFault),
    Exit(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetMessage {
    pub src: u64,
    pub dst: u64,
    pub kind: u64,
    pub payload: u64,
    pub msg_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceEvent {
    pub step: usize,
    pub line: usize,
    pub kind: String,
    pub detail: String,
    pub env_snapshot: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct VirtualWorld {
    pub seed: u64,
    rng: u64,
    pub clock: u64,
    pub(crate) outside: Outside,
    pub node_id: u64,
    pub outbox: Vec<NetMessage>,
    pub next_msg_id: u64,
    pub tables: BTreeMap<String, Vec<BTreeMap<String, Value>>>,
    pub vecs: Vec<Vector>,
    pub maps: Vec<OrderedMap>,
    pub chans: Vec<VecDeque<Value>>,
    pub strbufs: Vec<Vec<u8>>,
    owners: Owners,
    /// The declared element types of the containers that hold untyped values: maps, channels and
    /// vectors of `Elem::Other`. One that is not here holds `u64`, as far as the program says.
    elem_tys: BTreeMap<Container, Arc<TypeExpr>>,
    pub audit_log: Vec<String>,
    pub console_out: Vec<String>,
    /// Print each line at once instead of keeping it in `console_out`.
    pub live_console: bool,
    pub out_buf: Vec<u8>,
    pub cli_args: Vec<String>,
    pub steps: usize,
    pub max_steps: usize,
    /// How many assertions and `ensures` were evaluated.
    pub checks: u64,
    /// Opt-in caller location for failures in executable documentation.
    pub(crate) test_site: Option<Span>,
    sandbox: Option<Vec<String>>,
    pub trace_enabled: bool,
    pub trace_log: Vec<TraceEvent>,
}

impl VirtualWorld {
    pub fn new(seed: u64) -> Self {
        let init_rng = if seed == 0 { 0x9e3779b97f4a7c15 } else { seed };
        VirtualWorld {
            seed,
            rng: init_rng,
            clock: 1_700_000_000 + (seed % 100_000),
            outside: Outside::simulated(seed),
            node_id: 0,
            outbox: Vec::new(),
            next_msg_id: 1,
            tables: BTreeMap::new(),
            vecs: Vec::new(),
            maps: Vec::new(),
            chans: Vec::new(),
            strbufs: Vec::new(),
            owners: Owners::default(),
            elem_tys: BTreeMap::new(),
            audit_log: Vec::new(),
            console_out: Vec::new(),
            live_console: false,
            out_buf: Vec::new(),
            cli_args: Vec::new(),
            steps: 0,
            max_steps: 10_000_000,
            checks: 0,
            test_site: None,
            sandbox: None,
            trace_enabled: false,
            trace_log: Vec::new(),
        }
    }

    /// Gives the program the files, the time, the network and the environment of this computer.
    pub fn use_real_outside(&mut self) {
        self.outside = Outside::Real;
    }

    pub fn record_trace(
        &mut self,
        line: usize,
        kind: &str,
        detail: String,
        env: &BTreeMap<String, Value>,
    ) {
        if !self.trace_enabled || self.trace_log.len() >= 256 {
            return;
        }
        let env_snapshot = env.iter().map(|(k, v)| (k.clone(), v.display())).collect();
        self.trace_log.push(TraceEvent {
            step: self.steps,
            line,
            kind: kind.to_string(),
            detail,
            env_snapshot,
        });
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
}

enum ControlFlow {
    Normal(Value),
    Return(Value),
    Break,
    Continue,
}

/// What `old(..)` reads in a call: copies of the arguments, and the tables that the function uses.
#[derive(Debug, PartialEq)]
pub struct OnEntry {
    args: BTreeMap<String, Value>,
    tables: BTreeMap<String, Vec<BTreeMap<String, Value>>>,
}

/// The variables of the place where the program has a closure or the arm of a handler.
#[derive(Debug, Clone, PartialEq)]
pub struct Scope {
    coverage_module: Option<usize>,
    vars: BTreeMap<String, Value>,
    on_entry: Option<Arc<OnEntry>>,
}

/// The arms of a `handle`.
#[derive(Clone)]
struct Handler {
    effect: String,
    arms: Vec<HandlerArm>,
    scope: Scope,
}

/// A memoized call in a measure can succeed where machine arithmetic would fault.
/// Keep the arithmetic mode in the key, including when tasks exchange the cache.
type MemoCache = BTreeMap<(String, i128, bool), Value>;

pub struct Interpreter<'a> {
    coverage: Option<Coverage>,
    coverage_module: Option<usize>,
    module: Program<'a>,
    tables_def: Arc<BTreeMap<String, Arc<TableDef>>>,
    fns: Arc<BTreeMap<String, Arc<FnDef>>>,
    types: Arc<DeclaredTypes>,
    tests: Arc<BTreeMap<String, Block>>,
    /// The functions that have an `old(..)`.
    with_old: Arc<BTreeSet<String>>,
    /// The state for the `old(..)` of the current call, if its function has one.
    on_entry: Option<Arc<OnEntry>>,
    handlers: Vec<Handler>,
    memo_cache: MemoCache,
    resources: crate::stdlib::Resources,
    pub world: VirtualWorld,
    tasks: Tasks,
    /// The task that this interpreter runs.
    task: usize,
    /// The number of calls that it is in.
    depth: usize,
    /// Whether the function called from outside refused its arguments.
    rejected: bool,
    /// Whether it answers a request. The servers that it starts then end with the program.
    pub(crate) of_handler: bool,
    stack: Stack,
    probe: Option<Box<live::Probe<'a>>>,
    /// The functions that it does not call, with their names in the source. With this it calls no
    /// foreign function, either.
    refused: Option<Arc<BTreeMap<String, String>>>,
    /// Whether it evaluates a `decreases`.
    in_measure: bool,
    fuel: Fuel,
    /// The steps of all calls of `admits`.
    pub(crate) steps_of_checks: usize,
}

impl<'a> Interpreter<'a> {
    /// Ends each run that reaches a foreign function or one of `functions`, which are not proven.
    /// The call can be one that the source does not show, such as that of a `drop`.
    pub(crate) fn refusing(self, functions: Arc<BTreeMap<String, String>>) -> Self {
        Interpreter {
            refused: Some(functions),
            ..self
        }
    }

    pub fn new(m: &'a Module, seed: u64) -> Self {
        let mut lowered = m.clone();
        lower_with_drops(
            &mut lowered,
            Target::Interpreter {
                closures: closures::lower_closures,
            },
        );
        let mut fns = BTreeMap::new();
        let mut with_old = BTreeSet::new();
        let types = DeclaredTypes::of(&lowered);
        let mut tests = BTreeMap::new();
        let mut tables_def = BTreeMap::new();
        for item in lowered.items {
            match item {
                Item::Table(t) => {
                    tables_def.insert(t.name.clone(), Arc::new(t));
                }
                Item::Fn(f) => {
                    if olds::in_fn(&f) {
                        with_old.insert(f.name.clone());
                    }
                    fns.insert(f.name.clone(), Arc::new(f));
                }
                Item::Test(t) => {
                    tests.insert(t.name, t.body);
                }
                Item::Impl(im) => {
                    for mf in im.methods {
                        let has_old = olds::in_fn(&mf);
                        let base = im.target_ty.split_once('<').map(|(base, _)| base);
                        let mf = Arc::new(mf);
                        for target in std::iter::once(im.target_ty.as_str()).chain(base) {
                            let name = format!("{target}__{}", mf.name);
                            if has_old {
                                with_old.insert(name.clone());
                            }
                            fns.insert(name, mf.clone());
                        }
                    }
                }
                Item::Struct(_)
                | Item::Typestate(_)
                | Item::Effect(_)
                | Item::ExternFn(_)
                | Item::TypeAlias(_)
                | Item::Trait(_) => {}
            }
        }
        Interpreter {
            module: Program::Borrowed(m),
            coverage: None,
            coverage_module: None,
            tables_def: Arc::new(tables_def),
            tests: Arc::new(tests),
            fns: Arc::new(fns),
            types: Arc::new(types),
            with_old: Arc::new(with_old),
            on_entry: None,
            handlers: Vec::new(),
            memo_cache: BTreeMap::new(),
            resources: crate::stdlib::Resources::default(),
            world: VirtualWorld::new(seed),
            tasks: Tasks::default(),
            task: 0,
            depth: 0,
            rejected: false,
            of_handler: false,
            stack: Stack::default(),
            probe: None,
            refused: None,
            in_measure: false,
            fuel: Fuel::User,
            steps_of_checks: 0,
        }
    }

    pub fn set_coverage(&mut self, coverage: &Coverage) {
        self.coverage = Some(coverage.clone());
    }

    fn enter_module(&mut self, name: Option<&str>) -> Option<usize> {
        let module = self.coverage.as_ref().and_then(|c| c.module(name?));
        std::mem::replace(&mut self.coverage_module, module)
    }

    pub fn run_test(&mut self, t: &TestDef) -> Result<(), RuntimeFault> {
        self.enter_module(t.origin_module.as_deref());
        let tests = self.tests.clone();
        let body = tests.get(&t.name).unwrap_or(&t.body);
        self.deeper(|this| this.exec_block(body, &mut BTreeMap::new()).map(|_| ()))
    }

    /// Calls `name` from outside the program.
    pub fn run_entry(&mut self, name: &str, args: &mut [Value]) -> Outcome {
        self.rejected = false;
        match self.call_fn(name, args) {
            Ok(value) => Outcome::Value(value),
            Err(fault) if fault.is_inconclusive() => Outcome::Inconclusive(fault),
            Err(RuntimeFault::Exit(code)) => Outcome::Exit(code),
            Err(fault) if self.rejected => Outcome::Rejected(fault),
            Err(fault) => Outcome::Fault(fault),
        }
    }

    pub fn call_fn(&mut self, name: &str, args: &mut [Value]) -> Result<Value, RuntimeFault> {
        if let Some(refused) = &self.refused {
            // A copy of a generic function has the proof of its source.
            let source = crate::opt::generic_fns::source_callee(name);
            if let Some(name) = refused.get(name).or_else(|| refused.get(source)) {
                let what = format!("`{name}`, which is not proven");
                return Err(RuntimeFault::Refused(what));
            }
        }
        if let Some(probe) = &mut self.probe {
            probe.enter(name)?;
        }
        let result = self.deeper(|this| this.run_fn(name, args));
        if let Some(probe) = &mut self.probe {
            probe.leave();
        }
        result
    }

    fn run_fn(&mut self, name: &str, args: &mut [Value]) -> Result<Value, RuntimeFault> {
        let f =
            self.fns.get(name).cloned().ok_or_else(|| {
                RuntimeFault::RuntimeError(format!("unknown function '{}'", name))
            })?;

        if args.len() != f.params.len() {
            return Err(RuntimeFault::RuntimeError(format!(
                "function '{}' expects {} args, got {}",
                name,
                f.params.len(),
                args.len()
            )));
        }

        let memo_key = if f.memo && args.len() == 1 {
            args[0]
                .as_i128()
                .map(|k| (name.to_string(), k, self.in_measure))
        } else {
            None
        };
        if let Some(ref mk) = memo_key
            && let Some(cached) = self.memo_cache.get(mk)
        {
            return Ok(cached.clone());
        }

        let mut env: BTreeMap<String, Value> = BTreeMap::new();
        for (p, val) in f.params.iter().zip(args.iter()) {
            env.insert(p.name.clone(), self.conform_in(&f, val.clone(), &p.ty)?);
        }
        if let Some(events) = &mut self.world.sandbox
            && events.len() < 128
        {
            events.push(format!("{}:call {:.96}", self.world.steps, name));
        }
        if self.world.trace_enabled {
            self.world
                .record_trace(f.span.line, "call", format!("enter fn {}", name), &env);
        }

        let caller_module = self.enter_module(f.origin_module.as_deref());
        let on_entry = (self.with_old.contains(name)).then(|| self.state_on_entry(&f, &env));
        let of_caller = std::mem::replace(&mut self.on_entry, on_entry);
        // Glue walks existing owners. A user destructor it reaches can loop.
        let fuel = if f.is_drop_glue {
            Fuel::Glue
        } else {
            Fuel::User
        };
        let caller = std::mem::replace(&mut self.fuel, fuel);
        let result = match self.check_requires(&f, &env) {
            Ok(()) => self.run_body(&f, name, &mut env),
            Err(fault) => Err(fault),
        };
        self.coverage_module = caller_module;
        self.fuel = caller;
        self.on_entry = of_caller;
        let ret_val = result?;

        // Write back `mut` parameters (Mutable Value Semantics inout!)
        for (idx, p) in f.params.iter().enumerate() {
            if p.mode == ParamMode::Mut
                && let Some(updated) = env.get(&p.name)
            {
                args[idx] = updated.clone();
            }
        }

        if let Some(mk) = memo_key
            && !self.value_needs_drop(&ret_val)
        {
            self.memo_cache.insert(mk, ret_val.clone());
        }
        Ok(ret_val)
    }

    fn state_on_entry(&mut self, f: &FnDef, env: &BTreeMap<String, Value>) -> Arc<OnEntry> {
        let world = &mut self.world;
        let args = env.iter();
        let args = args.map(|(name, value)| (name.clone(), world.copy_of(value)));
        let args = args.collect();
        // The other tables are the same at the end of the call.
        let tables = f.uses.iter();
        let tables = tables.filter(|name| self.tables_def.contains_key(*name));
        let tables = tables.map(|table| {
            let rows = world.tables.get(table).cloned();
            (table.clone(), rows.unwrap_or_default())
        });
        let tables = tables.collect();
        Arc::new(OnEntry { args, tables })
    }

    /// `inner` in the state that the current call started with.
    fn eval_old(
        &mut self,
        inner: &Expr,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let Some(on_entry) = self.on_entry.clone() else {
            return self.eval_expr(inner, env);
        };
        self.at_entry(&on_entry, env, |vm, env| vm.eval_own_body(inner, env))
    }

    fn at_entry<T>(
        &mut self,
        on_entry: &OnEntry,
        env: &BTreeMap<String, Value>,
        eval: impl FnOnce(&mut Self, &mut BTreeMap<String, Value>) -> T,
    ) -> T {
        let mut env = env.clone();
        env.extend(on_entry.args.clone());
        let mut now = BTreeMap::new();
        for (table, rows) in &on_entry.tables {
            let rows = self.world.tables.insert(table.clone(), rows.clone());
            now.insert(table.clone(), rows.unwrap_or_default());
        }
        let value = eval(self, &mut env);
        self.world.tables.extend(now);
        value
    }

    fn run_body(
        &mut self,
        f: &FnDef,
        name: &str,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<Value, RuntimeFault> {
        let ret_val = match self.exec_block(&f.body, env) {
            Ok(ControlFlow::Normal(v) | ControlFlow::Return(v)) => {
                self.conform_in(f, v, &f.ret_ty)?
            }
            Ok(ControlFlow::Break | ControlFlow::Continue) => Value::Unit,
            Err(fault) => {
                self.world
                    .record_trace(f.span.line, "fault", fault.display(), env);
                return Err(fault);
            }
        };

        // Check `ensures`
        if !f.ensures.is_empty() {
            let mut ens_env = env.clone();
            if let Some(ref bind) = f.ensures_bind {
                ens_env.insert(bind.clone(), ret_val.clone());
            }
            for ens in &f.ensures {
                self.world.checks += 1;
                let ev = self.eval_contract(ens, &ens_env)?;
                if ev.as_bool() != Some(true) {
                    let es = fmt::format_expr(ens);
                    self.world.record_trace(
                        ens.span().line,
                        "fault",
                        format!("ensures violated: {} (ret={})", es, ret_val.display()),
                        &ens_env,
                    );
                    return Err(RuntimeFault::EnsuresViolated(es));
                }
            }
        }
        if self.world.trace_enabled {
            self.world.record_trace(
                f.span.line,
                "return",
                format!("fn {} => {}", name, ret_val.display()),
                env,
            );
        }
        Ok(ret_val)
    }

    fn check_requires(
        &mut self,
        f: &FnDef,
        env: &BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        for req in &f.requires {
            let holds = self.eval_contract(req, env);
            // A broken rule of a function that `req` calls is a fault, not a refusal.
            let broken_inside = matches!(
                holds,
                Err(RuntimeFault::RequiresViolated(_)
                    | RuntimeFault::EnsuresViolated(_)
                    | RuntimeFault::InvariantViolated(_)
                    | RuntimeFault::DecreasesViolated(_)
                    | RuntimeFault::AssertionFailed(_))
            );
            let entry = self.depth == 1;
            self.rejected |= entry && holds.is_err() && !broken_inside;
            let holds = holds?.as_bool() == Some(true);
            self.observe_condition(req, holds);
            if !holds {
                self.rejected |= entry;
                let rs = fmt::format_expr(req);
                let detail = format!("requires violated: {}", rs);
                self.world
                    .record_trace(req.span().line, "fault", detail, env);
                return Err(RuntimeFault::RequiresViolated(rs));
            }
        }
        Ok(())
    }

    fn value_needs_drop(&self, v: &Value) -> bool {
        match v {
            Value::Ptr(_)
            | Value::VecHandle(_)
            | Value::MapHandle(_)
            | Value::ChanHandle(_)
            | Value::StrBufHandle(_)
            | Value::TensorPtr(_) => true,
            Value::Struct(sn, fields) => {
                self.fns.contains_key(&format!("{sn}__drop"))
                    || self.fns.contains_key(&format!("__ax_drop_glue_{sn}"))
                    || fields.values().any(|fv| self.value_needs_drop(fv))
            }
            Value::Variant(_, _, fields) => fields.values().any(|fv| self.value_needs_drop(fv)),
            _ => false,
        }
    }

    fn observe_condition(&mut self, expr: &Expr, taken: bool) {
        if let Some(probe) = &mut self.probe {
            probe.decision(expr.span(), fmt::format_expr(expr), taken);
        }
    }

    fn glue_call(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Call { callee, .. } if self.fns.get(callee).is_some_and(|f| f.is_drop_glue))
    }

    fn tick(&mut self) -> Result<(), RuntimeFault> {
        if self.fuel == Fuel::Glue {
            Ok(())
        } else {
            self.spend(1)
        }
    }

    /// Pays for `count` elements before a builtin makes them.
    fn spend(&mut self, count: usize) -> Result<(), RuntimeFault> {
        self.world.spend(count)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fuel {
    User,
    // A rewritten operation can contain source loops in its arguments.
    // Their iteration ticks still count, even when expression ticks do not.
    GlueArguments,
    Glue,
}

/// What `a == b` says. `lower_struct_eq` makes compiled code compare aggregates in the same way.
fn values_eq(a: &Value, b: &Value) -> bool {
    let fields_eq = |xs: &BTreeMap<String, Value>, ys: &BTreeMap<String, Value>| {
        let mut pairs = xs.iter().zip(ys);
        xs.len() == ys.len() && pairs.all(|((f, x), (g, y))| f == g && values_eq(x, y))
    };
    match (a, b) {
        (Value::F64(_), _) | (_, Value::F64(_)) => a.as_f64() == b.as_f64(),
        (Value::Struct(s, xs), Value::Struct(t, ys)) => s == t && fields_eq(xs, ys),
        (Value::Variant(s, v, xs), Value::Variant(t, w, ys)) => {
            s == t && v == w && fields_eq(xs, ys)
        }
        _ => match (a.as_i128(), b.as_i128()) {
            // A `u64` that meets an `i64` becomes `i64`, see `same_int_ty`.
            (Some(x), Some(y)) => x as u64 == y as u64,
            _ => a == b,
        },
    }
}

fn eval_arith_add(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    match (l, r) {
        (Value::F64(a), Value::F64(b)) => Ok(Value::F64(a + b)),
        (Value::U64(a), Value::U64(b)) => a
            .checked_add(*b)
            .map(Value::U64)
            .ok_or_else(|| RuntimeFault::Overflow(format!("u64_overflow on {}", ctx))),
        _ => {
            let a = l.as_i128().unwrap_or(0);
            let b = r.as_i128().unwrap_or(0);
            let s = a + b;
            if s < i64::MIN as i128 || s > i64::MAX as i128 {
                Err(RuntimeFault::Overflow(format!("i64_overflow on {}", ctx)))
            } else {
                Ok(Value::I64(s as i64))
            }
        }
    }
}

fn eval_arith_sub(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    match (l, r) {
        (Value::F64(a), Value::F64(b)) => Ok(Value::F64(a - b)),
        (Value::U64(a), Value::U64(b)) => a
            .checked_sub(*b)
            .map(Value::U64)
            .ok_or_else(|| RuntimeFault::Underflow(format!("u64_underflow on {}", ctx))),
        _ => {
            let a = l.as_i128().unwrap_or(0);
            let b = r.as_i128().unwrap_or(0);
            let s = a - b;
            if s < i64::MIN as i128 || s > i64::MAX as i128 {
                Err(RuntimeFault::Overflow(format!("i64_overflow on {}", ctx)))
            } else {
                Ok(Value::I64(s as i64))
            }
        }
    }
}

fn eval_arith_mul(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    match (l, r) {
        (Value::U64(a), Value::U64(b)) => a
            .checked_mul(*b)
            .map(Value::U64)
            .ok_or_else(|| RuntimeFault::Overflow(format!("u64_overflow on {}", ctx))),
        _ => {
            let a = l.as_i128().unwrap_or(0);
            let b = r.as_i128().unwrap_or(0);
            let s = a * b;
            if s < i64::MIN as i128 || s > i64::MAX as i128 {
                Err(RuntimeFault::Overflow(format!("i64_overflow on {}", ctx)))
            } else {
                Ok(Value::I64(s as i64))
            }
        }
    }
}

fn eval_arith_div(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    let b = r.as_i128().unwrap_or(0);
    if b == 0 {
        return Err(RuntimeFault::DivByZero(format!("div_by_zero on {}", ctx)));
    }
    match (l, r) {
        (Value::U64(a), Value::U64(bv)) => Ok(Value::U64(a / bv)),
        _ => i64::try_from(l.as_i128().unwrap_or(0) / b)
            .map(Value::I64)
            .map_err(|_| RuntimeFault::Overflow(format!("i64_overflow on {ctx}"))),
    }
}

fn eval_arith_mod(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    let b = r.as_i128().unwrap_or(0);
    if b == 0 {
        return Err(RuntimeFault::DivByZero(format!("mod_by_zero on {}", ctx)));
    }
    match (l, r) {
        (Value::U64(a), Value::U64(bv)) => Ok(Value::U64(a % bv)),
        // Its quotient does not fit.
        _ if b == -1 && l.as_i128() == Some(i64::MIN.into()) => {
            Err(RuntimeFault::Overflow(format!("i64_overflow on {ctx}")))
        }
        _ => Ok(Value::I64((l.as_i128().unwrap_or(0) % b) as i64)),
    }
}

fn apply_assign_op(
    old: &Value,
    op: AssignOp,
    rhs: &Value,
    ctx: &str,
) -> Result<Value, RuntimeFault> {
    let (old, rhs) = same_int_ty(old.clone(), rhs.clone());
    match op {
        AssignOp::Assign => Ok(rhs),
        AssignOp::AddAssign => eval_arith_add(&old, &rhs, ctx),
        AssignOp::SubAssign => eval_arith_sub(&old, &rhs, ctx),
    }
}

fn extract_mut_target(expr: &Expr) -> Option<(String, Vec<String>)> {
    match expr {
        Expr::Var(v, _) => Some((v.clone(), Vec::new())),
        Expr::FieldAccess {
            expr: inner, field, ..
        } => {
            let (root, mut fields) = extract_mut_target(inner)?;
            fields.push(field.clone());
            Some((root, fields))
        }
        _ => None,
    }
}

fn write_back_mut_target(
    env: &mut BTreeMap<String, Value>,
    root: &str,
    fields: &[String],
    new_val: Value,
) {
    if fields.is_empty() {
        let updated = keep_int_ty(env.get(root), new_val);
        env.insert(root.to_string(), updated);
        return;
    }
    let Some(mut cur) = env.get_mut(root) else {
        return;
    };
    for f in &fields[..fields.len() - 1] {
        cur = match cur {
            Value::Struct(_, fs) | Value::Variant(_, _, fs) => match fs.get_mut(f) {
                Some(next) => next,
                None => return,
            },
            _ => return,
        };
    }
    let last = &fields[fields.len() - 1];
    if let Value::Struct(_, fs) | Value::Variant(_, _, fs) = cur {
        let updated = keep_int_ty(fs.get(last), new_val);
        fs.insert(last.clone(), updated);
    }
}
