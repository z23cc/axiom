use crate::ast::*;
use crate::fmt;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::stdlib::ForeignPtr;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{c_void, CStr, CString};
use std::sync::Arc;

mod expr;
mod input;
mod int_ty;
pub(crate) mod live;
mod memory;
mod methods;
mod stmt;
mod tasks;
use int_ty::{eval_bitwise, keep_int_ty, same_int_ty};
use memory::{Container, Owners};
use tasks::{Program, Stack, Tasks};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
    Unit,
    Key(String, u64),
    VecHandle(usize),
    VecF64Handle(usize),
    VecStrHandle(usize),
    VecU8Handle(usize),
    VecF32Handle(usize),
    VecStructHandle(usize),
    MapHandle(usize),
    ChanHandle(usize),
    StrBufHandle(usize),
    TensorPtr(usize),
    FnRef(String),
    Ptr(Arc<ForeignPtr>),
    Struct(String, BTreeMap<String, Value>),
    Variant(String, String, BTreeMap<String, Value>),
    /// The variables are shared: each closure keeps the closures that were made before it.
    ClosureVal(Vec<String>, Box<Expr>, Arc<BTreeMap<String, Value>>),
}

impl Value {
    pub fn display(&self) -> String {
        match self {
            Value::U64(v) => v.to_string(),
            Value::I64(v) => v.to_string(),
            Value::F64(v) => format!("{}", v),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => format!("\"{}\"", s),
            Value::Unit => "()".into(),
            Value::Key(t, id) => format!("Key<{}>#{}", t, id),
            Value::VecHandle(id) => format!("Vec#{}", id),
            Value::VecF64Handle(id) => format!("Vec<f64>#{}", id),
            Value::VecStrHandle(id) => format!("Vec<str>#{}", id),
            Value::VecU8Handle(id) => format!("Vec<u8>#{}", id),
            Value::VecF32Handle(id) => format!("Vec<f32>#{}", id),
            Value::VecStructHandle(id) => format!("Vec<struct>#{}", id),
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
                format!("{} {{ {} }}", n, parts.join(", "))
            }
            Value::Variant(ts, v, fs) => {
                let parts: Vec<String> = fs
                    .iter()
                    .map(|(k, val)| format!("{}: {}", k, val.display()))
                    .collect();
                format!("{}.{} {{ {} }}", ts, v, parts.join(", "))
            }
            Value::ClosureVal(ps, _, _) => format!("|{}| <closure>", ps.join(", ")),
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
    Str(String),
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
    AssertionFailed(String),
    DeclaredFail(String, Option<String>),
    RuntimeError(String),
    StepLimitExceeded,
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
    pub fn display(&self) -> String {
        match self {
            RuntimeFault::Overflow(s) => format!("overflow: {}", s),
            RuntimeFault::Underflow(s) => format!("underflow: {}", s),
            RuntimeFault::DivByZero(s) => format!("div_by_zero: {}", s),
            RuntimeFault::RequiresViolated(s) => format!("requires violated: {}", s),
            RuntimeFault::EnsuresViolated(s) => format!("ensures violated: {}", s),
            RuntimeFault::AssertionFailed(s) => format!("assertion failed: {}", s),
            RuntimeFault::DeclaredFail(e, m) => match m {
                Some(msg) => format!("fail {}({})", e, msg),
                None => format!("fail {}", e),
            },
            RuntimeFault::RuntimeError(s) => format!("runtime error: {}", s),
            RuntimeFault::StepLimitExceeded => "deterministic step fuel exhausted".into(),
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
    /// The steps were used up. This says nothing about the program.
    OutOfSteps,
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
    pub node_id: u64,
    pub outbox: Vec<NetMessage>,
    pub next_msg_id: u64,
    pub tables: BTreeMap<String, Vec<BTreeMap<String, Value>>>,
    pub vecs: Vec<Vec<u64>>,
    pub vec_f64s: Vec<Vec<f64>>,
    pub vec_strs: Vec<Vec<String>>,
    pub vec_u8s: Vec<Vec<u8>>,
    pub vec_f32s: Vec<Vec<f32>>,
    pub vec_structs: Vec<Vec<Value>>,
    pub maps: Vec<BTreeMap<MapKey, Value>>,
    pub chans: Vec<VecDeque<Value>>,
    pub strbufs: Vec<String>,
    owners: Owners,
    /// Containers hold untyped values. The ones declared with `i64` elements are recorded here.
    i64_containers: BTreeSet<Container>,
    pub audit_log: Vec<String>,
    pub console_out: Vec<String>,
    /// Print each line at once instead of keeping it in `console_out`.
    pub live_console: bool,
    pub out_buf: String,
    pub cli_args: Vec<String>,
    pub steps: usize,
    pub max_steps: usize,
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
            node_id: 0,
            outbox: Vec::new(),
            next_msg_id: 1,
            tables: BTreeMap::new(),
            vecs: Vec::new(),
            vec_f64s: Vec::new(),
            vec_strs: Vec::new(),
            vec_u8s: Vec::new(),
            vec_f32s: Vec::new(),
            vec_structs: Vec::new(),
            maps: Vec::new(),
            chans: Vec::new(),
            strbufs: Vec::new(),
            owners: Owners::default(),
            i64_containers: BTreeSet::new(),
            audit_log: Vec::new(),
            console_out: Vec::new(),
            live_console: false,
            out_buf: String::new(),
            cli_args: Vec::new(),
            steps: 0,
            max_steps: 10_000_000,
            trace_enabled: false,
            trace_log: Vec::new(),
        }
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

    pub fn now(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }
}

enum ControlFlow {
    Normal(Value),
    Return(Value),
    Break,
    Continue,
}

pub struct Interpreter<'a> {
    module: Program<'a>,
    tables_def: Arc<BTreeMap<String, Arc<TableDef>>>,
    fns: Arc<BTreeMap<String, Arc<FnDef>>>,
    types: Arc<DeclaredTypes>,
    tests: Arc<BTreeMap<String, Block>>,
    handlers: Vec<(String, Vec<HandlerArm>)>,
    memo_cache: BTreeMap<(String, i128), Value>,
    resources: crate::stdlib::Resources,
    pub world: VirtualWorld,
    tasks: Tasks,
    /// The task that this interpreter runs.
    task: usize,
    /// The number of calls that it is in.
    depth: usize,
    /// Whether the function called from outside refused its arguments.
    rejected: bool,
    stack: Stack,
    probe: Option<Box<live::Probe<'a>>>,
}

impl<'a> Interpreter<'a> {
    pub fn new(m: &'a Module, seed: u64) -> Self {
        let mut lowered = m.clone();
        crate::stdlib::link_referenced_stdlib(&mut lowered);
        if crate::opt::generic_types::has_generic_adts(&lowered) {
            monomorphize_generic_fns(&mut lowered, OnUnknownType::KeepCall);
            crate::opt::generic_types::monomorphize_generic_types(&mut lowered);
        }
        crate::opt::generic_types::erase_labels(&mut lowered);
        crate::opt::mono::lower_tries_and_ranges(&mut lowered);
        crate::opt::mono::mark_merged_stages(&mut lowered);
        crate::opt::drop_pass::insert_deterministic_drops(&mut lowered);
        let mut fns = BTreeMap::new();
        let types = DeclaredTypes::of(&lowered);
        let mut tests = BTreeMap::new();
        let mut tables_def = BTreeMap::new();
        for item in lowered.items {
            match item {
                Item::Table(t) => {
                    tables_def.insert(t.name.clone(), Arc::new(t));
                }
                Item::Fn(f) => {
                    fns.insert(f.name.clone(), Arc::new(f));
                }
                Item::Test(t) => {
                    tests.insert(t.name, t.body);
                }
                Item::Impl(im) => {
                    for mf in im.methods {
                        let mf = Arc::new(mf);
                        fns.insert(format!("{}__{}", im.target_ty, mf.name), mf.clone());
                        if let Some((base, _)) = im.target_ty.split_once('<') {
                            fns.insert(format!("{}__{}", base, mf.name), mf);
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
            tables_def: Arc::new(tables_def),
            tests: Arc::new(tests),
            fns: Arc::new(fns),
            types: Arc::new(types),
            handlers: Vec::new(),
            memo_cache: BTreeMap::new(),
            resources: crate::stdlib::Resources::default(),
            world: VirtualWorld::new(seed),
            tasks: Tasks::default(),
            task: 0,
            depth: 0,
            rejected: false,
            stack: Stack::default(),
            probe: None,
        }
    }

    pub fn run_test(&mut self, t: &TestDef) -> Result<(), RuntimeFault> {
        let tests = self.tests.clone();
        let body = tests.get(&t.name).unwrap_or(&t.body);
        self.deeper(|this| this.exec_block(body, &mut BTreeMap::new()).map(|_| ()))
    }

    /// Calls `name` from outside the program.
    pub fn run_entry(&mut self, name: &str, args: &mut [Value]) -> Outcome {
        self.rejected = false;
        match self.call_fn(name, args) {
            Ok(value) => Outcome::Value(value),
            Err(RuntimeFault::StepLimitExceeded) => Outcome::OutOfSteps,
            Err(RuntimeFault::Exit(code)) => Outcome::Exit(code),
            Err(fault) if self.rejected => Outcome::Rejected(fault),
            Err(fault) => Outcome::Fault(fault),
        }
    }

    pub fn call_fn(&mut self, name: &str, args: &mut [Value]) -> Result<Value, RuntimeFault> {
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
            args[0].as_i128().map(|k| (name.to_string(), k))
        } else {
            None
        };
        if let Some(ref mk) = memo_key {
            if let Some(cached) = self.memo_cache.get(mk) {
                return Ok(cached.clone());
            }
        }

        let mut env: BTreeMap<String, Value> = BTreeMap::new();
        for (p, val) in f.params.iter().zip(args.iter()) {
            env.insert(p.name.clone(), self.conform(val.clone(), &p.ty));
        }
        if self.world.trace_enabled {
            self.world
                .record_trace(f.span.line, "call", format!("enter fn {}", name), &env);
        }

        let need_old = !f.requires.is_empty() || !f.ensures.is_empty();
        let old_env = if need_old { Some(env.clone()) } else { None };
        let old_tables = if need_old {
            Some(self.world.tables.clone())
        } else {
            None
        };

        let accepted = self.check_requires(&f, &mut env, old_env.as_ref(), old_tables.as_ref());
        self.rejected |= self.depth == 1 && accepted.is_err();
        accepted?;

        let ret_val = match self.exec_block(&f.body, &mut env) {
            Ok(ControlFlow::Normal(v) | ControlFlow::Return(v)) => self.conform(v, &f.ret_ty),
            Ok(ControlFlow::Break | ControlFlow::Continue) => self.conform(Value::Unit, &f.ret_ty),
            Err(fault) => {
                self.world
                    .record_trace(f.span.line, "fault", fault.display(), &env);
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
                let ev =
                    self.eval_own_body(ens, &mut ens_env, old_env.as_ref(), old_tables.as_ref())?;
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
                &env,
            );
        }

        // Write back `mut` parameters (Mutable Value Semantics inout!)
        for (idx, p) in f.params.iter().enumerate() {
            if p.mode == ParamMode::Mut {
                if let Some(updated) = env.get(&p.name) {
                    args[idx] = updated.clone();
                }
            }
        }

        if let Some(mk) = memo_key {
            if !self.value_needs_drop(&ret_val) {
                self.memo_cache.insert(mk, ret_val.clone());
            }
        }
        Ok(ret_val)
    }

    fn check_requires(
        &mut self,
        f: &FnDef,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<(), RuntimeFault> {
        for req in &f.requires {
            let holds = self.eval_own_body(req, env, old_env, old_tables)?.as_bool() == Some(true);
            self.observe_condition(req, holds);
            if !holds {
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

    fn tick(&mut self) -> Result<(), RuntimeFault> {
        self.world.steps += 1;
        if self.world.steps > self.world.max_steps {
            return Err(RuntimeFault::StepLimitExceeded);
        }
        Ok(())
    }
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
        _ => Ok(Value::I64((l.as_i128().unwrap_or(0) / b) as i64)),
    }
}

fn eval_arith_mod(l: &Value, r: &Value, ctx: &str) -> Result<Value, RuntimeFault> {
    let b = r.as_i128().unwrap_or(0);
    if b == 0 {
        return Err(RuntimeFault::DivByZero(format!("mod_by_zero on {}", ctx)));
    }
    match (l, r) {
        (Value::U64(a), Value::U64(bv)) => Ok(Value::U64(a % bv)),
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
