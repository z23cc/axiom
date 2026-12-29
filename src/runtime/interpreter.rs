use crate::ast::*;
use crate::fmt;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::stdlib::ForeignPtr;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{c_void, CStr, CString};
use std::sync::Arc;

mod int_ty;
use int_ty::{eval_bitwise, keep_int_ty, same_int_ty, Container};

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
    VecStructHandle(usize),
    MapHandle(usize),
    StrMapHandle(usize),
    ChanHandle(usize),
    TensorPtr(usize),
    FnRef(String),
    Ptr(Arc<ForeignPtr>),
    Struct(String, BTreeMap<String, Value>),
    Variant(String, String, BTreeMap<String, Value>),
    ClosureVal(Vec<String>, Box<Expr>, BTreeMap<String, Value>),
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
            Value::VecStructHandle(id) => format!("Vec<struct>#{}", id),
            Value::MapHandle(id) => format!("Map#{}", id),
            Value::StrMapHandle(id) => format!("Map<str,u64>#{}", id),
            Value::ChanHandle(id) => format!("Channel#{}", id),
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
    /// Not a failure: a `return` inside an expression, on its way to the enclosing block.
    /// The interpreter never hands it to a caller.
    ReturnFromExpr(Box<Value>),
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
            RuntimeFault::ReturnFromExpr(v) => format!("return {}", v.display()),
        }
    }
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
    pub vec_structs: Vec<Vec<Value>>,
    pub maps: Vec<BTreeMap<u64, Value>>,
    pub smaps: Vec<BTreeMap<String, Value>>,
    pub chans: Vec<VecDeque<Value>>,
    i64_containers: BTreeSet<Container>,
    pub audit_log: Vec<String>,
    pub console_out: Vec<String>,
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
            vec_structs: Vec::new(),
            maps: Vec::new(),
            smaps: Vec::new(),
            chans: Vec::new(),
            i64_containers: BTreeSet::new(),
            audit_log: Vec::new(),
            console_out: Vec::new(),
            out_buf: String::new(),
            cli_args: Vec::new(),
            steps: 0,
            max_steps: 50_000,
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
}

pub struct Interpreter<'a> {
    module: &'a Module,
    tables_def: BTreeMap<String, &'a TableDef>,
    fns: BTreeMap<String, Arc<FnDef>>,
    types: DeclaredTypes,
    tests: BTreeMap<String, Block>,
    handlers: Vec<(String, Vec<HandlerArm>)>,
    memo_cache: BTreeMap<(String, i128), Value>,
    resources: crate::stdlib::Resources,
    pub world: VirtualWorld,
}

impl<'a> Interpreter<'a> {
    pub fn new(m: &'a Module, seed: u64) -> Self {
        let tables_def = m
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Table(t) => Some((t.name.clone(), t)),
                _ => None,
            })
            .collect();
        let mut lowered = m.clone();
        crate::stdlib::link_referenced_stdlib(&mut lowered);
        if crate::opt::generic_types::has_generic_adts(&lowered) {
            monomorphize_generic_fns(&mut lowered, OnUnknownType::KeepCall);
            crate::opt::generic_types::monomorphize_generic_types(&mut lowered);
        }
        crate::opt::drop_pass::lower_drops(&mut lowered, true);
        let mut fns = BTreeMap::new();
        let types = DeclaredTypes::of(&lowered);
        let mut tests = BTreeMap::new();
        for item in lowered.items {
            match item {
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
                | Item::Table(_)
                | Item::Typestate(_)
                | Item::Effect(_)
                | Item::ExternFn(_)
                | Item::TypeAlias(_)
                | Item::Trait(_) => {}
            }
        }
        Interpreter {
            module: m,
            tables_def,
            tests,
            fns,
            types,
            handlers: Vec::new(),
            memo_cache: BTreeMap::new(),
            resources: crate::stdlib::Resources::default(),
            world: VirtualWorld::new(seed),
        }
    }

    pub fn run_test(&mut self, t: &TestDef) -> Result<(), RuntimeFault> {
        let mut env = BTreeMap::new();
        let body = self.tests.get(&t.name).unwrap_or(&t.body).clone();
        let _ = self.exec_block(&body, &mut env)?;
        Ok(())
    }

    pub fn call_fn(&mut self, name: &str, args: &mut [Value]) -> Result<Value, RuntimeFault> {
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

        // Check `requires`
        for req in &f.requires {
            let rv = self.eval_own_body(req, &mut env, old_env.as_ref(), old_tables.as_ref())?;
            if rv.as_bool() != Some(true) {
                let rs = fmt::format_expr(req);
                self.world.record_trace(
                    req.span().line,
                    "fault",
                    format!("requires violated: {}", rs),
                    &env,
                );
                return Err(RuntimeFault::RequiresViolated(rs));
            }
        }

        let ret_val = match self.exec_block(&f.body, &mut env) {
            Ok(ControlFlow::Normal(v) | ControlFlow::Return(v)) => self.conform(v, &f.ret_ty),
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

    fn value_needs_drop(&self, v: &Value) -> bool {
        match v {
            Value::Ptr(_)
            | Value::VecHandle(_)
            | Value::MapHandle(_)
            | Value::ChanHandle(_)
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

    fn tick(&mut self) -> Result<(), RuntimeFault> {
        self.world.steps += 1;
        if self.world.steps > self.world.max_steps {
            return Err(RuntimeFault::StepLimitExceeded);
        }
        Ok(())
    }

    fn exec_block(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        match self.exec_stmts(blk, env) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(ControlFlow::Return(*v)),
            flow => flow,
        }
    }

    /// Evaluates a body that native code compiles as its own function (a closure, a handler
    /// arm, a contract, `comptime`). A `return` there leaves that body only.
    fn eval_own_body(
        &mut self,
        body: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        match self.eval_expr(body, env, old_env, old_tables) {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok(*v),
            res => res,
        }
    }

    fn exec_stmts(
        &mut self,
        blk: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        for stmt in &blk.stmts {
            self.tick()?;
            match stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    let mut v = self.eval_expr(value, env, None, None)?;
                    if let (Some(TypeExpr::Named(n)), Value::VecHandle(vid)) = (ty, &v) {
                        if n.starts_with("Vec<")
                            && n.ends_with('>')
                            && n != "Vec<f64>"
                            && n != "Vec<str>"
                            && self.world.vecs.get(*vid).is_some_and(|w| w.is_empty())
                        {
                            let sid = self.world.vec_structs.len();
                            self.world.vec_structs.push(Vec::new());
                            v = Value::VecStructHandle(sid);
                        }
                    }
                    if let Some(ty) = ty {
                        v = self.conform(v, ty);
                    }
                    let v_disp = if self.world.trace_enabled {
                        v.display()
                    } else {
                        String::new()
                    };
                    env.insert(name.clone(), v);
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "let",
                            format!("{} = {}", name, v_disp),
                            env,
                        );
                    }
                }
                Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                } => {
                    self.exec_assign(target, *op, value, *span, env)?;
                }
                Stmt::Return { value, .. } => {
                    let v = match value {
                        Some(e) => self.eval_expr(e, env, None, None)?,
                        None => Value::Unit,
                    };
                    return Ok(ControlFlow::Return(v));
                }
                Stmt::Fail {
                    err_name, message, ..
                } => {
                    let m = match message {
                        Some(e) => Some(self.eval_expr(e, env, None, None)?.display()),
                        None => None,
                    };
                    return Err(RuntimeFault::DeclaredFail(err_name.clone(), m));
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    span,
                } => {
                    let c = self.eval_expr(cond, env, None, None)?;
                    let taken = c.as_bool() == Some(true);
                    if self.world.trace_enabled {
                        self.world.record_trace(
                            span.line,
                            "branch",
                            format!("if ({}) => {}", fmt::format_expr(cond), taken),
                            env,
                        );
                    }
                    if taken {
                        if let ControlFlow::Return(v) = self.exec_block(then_blk, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    } else if let Some(eb) = else_blk {
                        if let ControlFlow::Return(v) = self.exec_block(eb, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::While {
                    cond, body, span, ..
                } => {
                    while self.eval_expr(cond, env, None, None)?.as_bool() == Some(true) {
                        self.tick()?;
                        if self.world.trace_enabled {
                            self.world.record_trace(
                                span.line,
                                "while",
                                format!("loop ({}) => true", fmt::format_expr(cond)),
                                env,
                            );
                        }
                        if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                }
                | Stmt::ParFor {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    let s = self
                        .eval_expr(start, env, None, None)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    let e = self.eval_expr(end, env, None, None)?.as_i128().unwrap_or(0) as u64;
                    for i in s..e {
                        self.tick()?;
                        env.insert(var.clone(), Value::U64(i));
                        let flow = self.exec_block(body, env)?;
                        // `par_for` runs its body in worker functions, so `return` stays there.
                        if let (ControlFlow::Return(v), Stmt::ForRange { .. }) = (flow, stmt) {
                            return Ok(ControlFlow::Return(v));
                        }
                    }
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    if let ControlFlow::Return(v) = self.exec_for_in(var, iter, body, env)? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                // Tasks run sequentially, in order, so a Tier 2 run can be replayed exactly.
                Stmt::Parallel { body, .. } => {
                    if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::Spawn { body, .. } => {
                    // A `return` ends the task, not the function that started it.
                    let _ = self.exec_block(body, env)?;
                }
                Stmt::Arena { body, .. } => {
                    unsafe { crate::backend::jit_rt::axiom_arena_enter() };
                    let res = self.exec_block(body, env);
                    unsafe { crate::backend::jit_rt::axiom_arena_exit() };
                    if let ControlFlow::Return(v) = res? {
                        return Ok(ControlFlow::Return(v));
                    }
                }
                Stmt::ExprStmt { expr, .. } => {
                    let _ = self.eval_expr(expr, env, None, None)?;
                }
            }
        }
        if let Some(ref tail) = blk.tail {
            let v = self.eval_expr(tail, env, None, None)?;
            Ok(ControlFlow::Normal(v))
        } else {
            Ok(ControlFlow::Normal(Value::Unit))
        }
    }

    #[inline(never)]
    fn exec_for_in(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &Block,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<ControlFlow, RuntimeFault> {
        let iv = self.eval_expr(iter, env, None, None)?;
        let items: Vec<Value> = match iv {
            Value::VecHandle(vid) => self
                .world
                .vecs
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::U64)
                .collect(),
            Value::VecF64Handle(vid) => self
                .world
                .vec_f64s
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::F64)
                .collect(),
            Value::VecStrHandle(vid) => self
                .world
                .vec_strs
                .get(vid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Value::Str)
                .collect(),
            Value::VecStructHandle(vid) => {
                self.world.vec_structs.get(vid).cloned().unwrap_or_default()
            }
            other => {
                return Err(RuntimeFault::RuntimeError(format!(
                    "cannot iterate over {}",
                    other.display()
                )));
            }
        };
        for item in items {
            self.tick()?;
            env.insert(var.to_string(), item);
            if let ControlFlow::Return(v) = self.exec_block(body, env)? {
                return Ok(ControlFlow::Return(v));
            }
        }
        Ok(ControlFlow::Normal(Value::Unit))
    }

    #[inline(never)]
    fn exec_assign(
        &mut self,
        target: &LValue,
        op: AssignOp,
        value: &Expr,
        span: Span,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        let rhs = self.eval_expr(value, env, None, None)?;
        match target {
            LValue::Var(vname, _) => {
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    let old = env.get(vname).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!("unknown var '{}'", vname))
                    })?;
                    apply_assign_op(&old, op, &rhs, vname)?
                };
                let new_v = self.world.reassign(env.get(vname), new_v);
                let v_disp = if self.world.trace_enabled {
                    new_v.display()
                } else {
                    String::new()
                };
                env.insert(vname.clone(), new_v);
                if self.world.trace_enabled {
                    self.world.record_trace(
                        span.line,
                        "assign",
                        format!("{} {} => {}", vname, op.as_str(), v_disp),
                        env,
                    );
                }
            }
            LValue::Field { base, field, .. } => {
                let label = format!("{}.{}", base, field);
                let old_val = match env.get(base) {
                    Some(Value::Struct(_, fs)) | Some(Value::Variant(_, _, fs)) => {
                        fs.get(field).cloned()
                    }
                    _ => None,
                }
                .ok_or_else(|| RuntimeFault::RuntimeError(format!("missing field '{}'", label)))?;
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    apply_assign_op(&old_val, op, &rhs, &label)?
                };
                let new_v = self.world.reassign(Some(&old_val), new_v);
                if let Some(Value::Struct(_, fs)) | Some(Value::Variant(_, _, fs)) =
                    env.get_mut(base)
                {
                    fs.insert(field.clone(), new_v);
                }
            }
            LValue::TableField {
                table, key, field, ..
            } => {
                let kval = self.eval_expr(key, env, None, None)?;
                let idx = kval.row_index()?;
                let label = format!("{}[{}].{}", table, idx, field);
                let rows = self.world.tables.get_mut(table).ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("table '{}' empty", table))
                })?;
                let row = rows.get_mut(idx).ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!(
                        "table '{}' index {} out of bounds",
                        table, idx
                    ))
                })?;
                let old_val = row.get(field).cloned().ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("missing column '{}'", label))
                })?;
                let new_v = if op == AssignOp::Assign {
                    rhs
                } else {
                    apply_assign_op(&old_val, op, &rhs, &label)?
                };
                let new_v = keep_int_ty(Some(&old_val), new_v);
                let v_disp = if self.world.trace_enabled {
                    new_v.display()
                } else {
                    String::new()
                };
                row.insert(field.clone(), new_v);
                if self.world.trace_enabled {
                    self.world.record_trace(
                        span.line,
                        "assign",
                        format!("{} {} => {}", label, op.as_str(), v_disp),
                        env,
                    );
                }
            }
            LValue::Index { base, index, .. } => {
                let iv = self.eval_expr(index, env, None, None)?;
                let bval = env.get(base).cloned().ok_or_else(|| {
                    RuntimeFault::RuntimeError(format!("undefined collection '{}'", base))
                })?;
                match bval {
                    Value::VecHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vecs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let old = Value::U64(v[idx]);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        v[idx] = nv.as_i128().unwrap_or(0) as u64;
                    }
                    Value::VecF64Handle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_f64s.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<f64> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        let nv = match op {
                            AssignOp::Assign => rhs.as_f64().unwrap_or(0.0),
                            AssignOp::AddAssign => v[idx] + rhs.as_f64().unwrap_or(0.0),
                            AssignOp::SubAssign => v[idx] - rhs.as_f64().unwrap_or(0.0),
                        };
                        v[idx] = nv;
                    }
                    Value::VecStrHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_strs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<str> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        if let Value::Str(s) = rhs {
                            v[idx] = s;
                        }
                    }
                    Value::VecStructHandle(vid) => {
                        let idx = iv.as_i128().unwrap_or(0) as usize;
                        let v = self.world.vec_structs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                        })?;
                        if idx >= v.len() {
                            return Err(RuntimeFault::RuntimeError(format!(
                                "Vec<struct> index {} out of bounds (len={})",
                                idx,
                                v.len()
                            )));
                        }
                        v[idx] = rhs;
                    }
                    Value::MapHandle(mid) => {
                        let k = iv.as_i128().unwrap_or(0) as u64;
                        let stored = self
                            .world
                            .maps
                            .get(mid)
                            .ok_or_else(|| RuntimeFault::RuntimeError("invalid Map handle".into()))?
                            .get(&k)
                            .cloned();
                        let old = self.world.element(Container::Map(mid), stored);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        self.world.maps[mid].insert(k, nv);
                    }
                    Value::StrMapHandle(mid) => {
                        let k = match iv {
                            Value::Str(s) => s,
                            o => o.display(),
                        };
                        let stored = self
                            .world
                            .smaps
                            .get(mid)
                            .ok_or_else(|| {
                                RuntimeFault::RuntimeError("invalid Map<str,V> handle".into())
                            })?
                            .get(&k)
                            .cloned();
                        let old = self.world.element(Container::StrMap(mid), stored);
                        let nv = apply_assign_op(&old, op, &rhs, base)?;
                        self.world.smaps[mid].insert(k, nv);
                    }
                    _ => {
                        return Err(RuntimeFault::RuntimeError(format!(
                            "cannot index-assign into '{}'",
                            base
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        self.tick()?;
        match expr {
            Expr::IntLit(v, _) => {
                if *v >= 0 && *v <= u64::MAX as i128 {
                    Ok(Value::U64(*v as u64))
                } else {
                    Ok(Value::I64(*v as i64))
                }
            }
            Expr::FloatLit(bits, _) => Ok(Value::F64(f64::from_bits(*bits))),
            Expr::BoolLit(b, _) => Ok(Value::Bool(*b)),
            Expr::StrLit(s, _) => Ok(Value::Str(s.clone())),
            Expr::UnitLit(_) => Ok(Value::Unit),
            Expr::Hole { name, .. } => Err(RuntimeFault::RuntimeError(format!(
                "cannot execute incomplete typed hole `?{}`",
                name.as_deref().unwrap_or("")
            ))),
            Expr::Var(n, _) => env
                .get(n)
                .cloned()
                .or_else(|| self.fns.contains_key(n).then(|| Value::FnRef(n.clone())))
                .ok_or_else(|| RuntimeFault::RuntimeError(format!("unknown var '{}'", n))),
            Expr::Old(inner, _) => {
                let mut oe = old_env.cloned().unwrap_or_else(|| env.clone());
                let saved_tables = self.world.tables.clone();
                if let Some(ot) = old_tables {
                    self.world.tables = ot.clone();
                }
                let res = self.eval_expr(inner, &mut oe, old_env, old_tables);
                self.world.tables = saved_tables;
                res
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.eval_expr(inner, env, old_env, old_tables)?;
                match op {
                    UnaryOp::Not => Ok(Value::Bool(!v.as_bool().unwrap_or(false))),
                    UnaryOp::Neg => match v {
                        Value::F64(f) => Ok(Value::F64(-f)),
                        _ => {
                            let n = v.as_i128().unwrap_or(0);
                            Ok(Value::I64((-n) as i64))
                        }
                    },
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.eval_binary(*op, lhs, rhs, expr, env, old_env, old_tables)
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                let base = self.eval_expr(inner, env, old_env, old_tables)?;
                match base {
                    Value::Struct(_, fs) | Value::Variant(_, _, fs) => {
                        fs.get(field).cloned().ok_or_else(|| {
                            RuntimeFault::RuntimeError(format!("missing field '{}'", field))
                        })
                    }
                    _ => Err(RuntimeFault::RuntimeError(format!(
                        "cannot read field '{}' on {}",
                        field,
                        base.display()
                    ))),
                }
            }
            Expr::TableIndex { table, key, .. } => {
                self.eval_table_index(table, key, env, old_env, old_tables)
            }
            Expr::StructLit { name, fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let v = self.eval_expr(v, env, old_env, old_tables)?;
                    let ty = self.types.field(name, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref()));
                }
                Ok(Value::Struct(name.clone(), map))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let v = self.eval_expr(v, env, old_env, old_tables)?;
                    let ty = self.types.variant_field(typestate, variant, k).cloned();
                    map.insert(k.clone(), self.conform_opt(v, ty.as_ref()));
                }
                Ok(Value::Variant(typestate.clone(), variant.clone(), map))
            }
            Expr::Call { callee, args, .. } => {
                self.eval_call(callee, args, env, old_env, old_tables)
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.eval_method_call(receiver, method, args, env, old_env, old_tables),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let recv_val = self.eval_expr(receiver, env, old_env, old_tables)?;
                let tmp_name = format!("__ax_recv_expr_{}__", env.len());
                let saved = env.insert(tmp_name.clone(), recv_val);
                let res = self.eval_method_call(&tmp_name, method, args, env, old_env, old_tables);
                let updated = env.remove(&tmp_name);
                if let Some(prev) = saved {
                    env.insert(tmp_name, prev);
                }
                if res.is_ok() {
                    if let (Some((root, fields)), Some(new_val)) =
                        (extract_mut_target(receiver), updated)
                    {
                        write_back_mut_target(env, &root, &fields, new_val);
                    }
                }
                res
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, env, old_env, old_tables)
            }
            Expr::TierRpc { body, .. } => match self.exec_block(body, env)? {
                ControlFlow::Normal(v) | ControlFlow::Return(v) => Ok(v),
            },
            Expr::Match {
                scrutinee, arms, ..
            } => self.eval_match(scrutinee, arms, env, old_env, old_tables),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.eval_expr(cond, env, old_env, old_tables)?;
                let (blk, other) = if c.as_bool() == Some(true) {
                    (then_blk, else_blk)
                } else {
                    (else_blk, then_blk)
                };
                match self.exec_block(blk, env)? {
                    ControlFlow::Normal(v) => Ok(self.join_if(v, other, env)),
                    ControlFlow::Return(v) => Err(RuntimeFault::ReturnFromExpr(Box::new(v))),
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.handlers.push((effect.clone(), arms.clone()));
                let res = self.eval_expr(body, env, old_env, old_tables);
                self.handlers.pop();
                res
            }
            Expr::Closure { params, body, .. } => {
                Ok(Value::ClosureVal(params.clone(), body.clone(), env.clone()))
            }
            Expr::Comptime { expr: inner, .. } => {
                self.eval_own_body(inner, env, old_env, old_tables)
            }
            Expr::Try { expr: inner, .. } => self.eval_expr(inner, env, old_env, old_tables),
            Expr::FormatStr { parts, .. } => self.eval_format_str(parts, env, old_env, old_tables),
            Expr::VecLit { elems, .. } => self.eval_vec_lit(elems, env, old_env, old_tables),
        }
    }

    #[inline(never)]
    fn eval_table_index(
        &mut self,
        table: &str,
        key: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let kv = self.eval_expr(key, env, old_env, old_tables)?;
        if let Some(bval) = env.get(table).cloned() {
            return match bval {
                Value::VecHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v =
                        self.world.vecs.get(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::U64(val))
                }
                Value::VecF64Handle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_f64s.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                    })?;
                    let val = *v.get(idx).ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<f64> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::F64(val))
                }
                Value::VecStrHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_strs.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                    })?;
                    let val = v.get(idx).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<str> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(Value::Str(val))
                }
                Value::VecStructHandle(vid) => {
                    let idx = kv.as_i128().unwrap_or(0) as usize;
                    let v = self.world.vec_structs.get(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                    })?;
                    let val = v.get(idx).cloned().ok_or_else(|| {
                        RuntimeFault::RuntimeError(format!(
                            "Vec<struct> index {} out of bounds (len={})",
                            idx,
                            v.len()
                        ))
                    })?;
                    Ok(val)
                }
                Value::MapHandle(mid) => {
                    let k = kv.as_i128().unwrap_or(0) as u64;
                    let m =
                        self.world.maps.get(mid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Map handle".into())
                        })?;
                    Ok(self.world.element(Container::Map(mid), m.get(&k).cloned()))
                }
                Value::StrMapHandle(mid) => {
                    let k = match kv {
                        Value::Str(s) => s,
                        o => o.display(),
                    };
                    let m = self.world.smaps.get(mid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Map<str,V> handle".into())
                    })?;
                    Ok(self
                        .world
                        .element(Container::StrMap(mid), m.get(&k).cloned()))
                }
                other => Err(RuntimeFault::RuntimeError(format!(
                    "cannot index {}",
                    other.display()
                ))),
            };
        }
        let idx = kv.row_index()?;
        let row = self
            .world
            .tables
            .get(table)
            .and_then(|rows| rows.get(idx))
            .cloned()
            .ok_or_else(|| {
                RuntimeFault::RuntimeError(format!("table '{}' missing key {}", table, idx))
            })?;
        Ok(Value::Struct(table.to_string(), row))
    }

    #[inline(never)]
    fn eval_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let sv = self.eval_expr(scrutinee, env, old_env, old_tables)?;
        for arm in arms {
            let mut arm_env = env.clone();
            let mut bound_name: Option<String> = None;
            let matched = match (&arm.pattern, &sv) {
                (Pattern::Wildcard, _) => true,
                (Pattern::Bind(b), _) => {
                    arm_env.insert(b.clone(), sv.clone());
                    bound_name = Some(b.clone());
                    true
                }
                (Pattern::Bool(b), Value::Bool(vb)) => b == vb,
                (Pattern::Int(n), _) => sv.as_i128() == Some(*n),
                (
                    Pattern::Variant {
                        typestate,
                        variant,
                        bind,
                    },
                    Value::Variant(st, svar, _),
                ) if (typestate == st || typestate.split('<').next() == st.split('<').next())
                    && variant == svar =>
                {
                    if let Some(b) = bind {
                        arm_env.insert(b.clone(), sv.clone());
                        bound_name = Some(b.clone());
                    }
                    true
                }
                _ => false,
            };
            if matched {
                let sync_outer = |env: &mut BTreeMap<String, Value>,
                                  arm_env: &BTreeMap<String, Value>,
                                  bound: &Option<String>| {
                    for (k, v) in env.iter_mut() {
                        if bound.as_deref() != Some(k.as_str()) {
                            if let Some(updated) = arm_env.get(k) {
                                *v = updated.clone();
                            }
                        }
                    }
                };
                if let Some(ref g) = arm.guard {
                    let gv = self.eval_expr(g, &mut arm_env, old_env, old_tables);
                    sync_outer(env, &arm_env, &bound_name);
                    if gv?.as_bool() != Some(true) {
                        continue;
                    }
                }
                let res = self.eval_expr(&arm.body, &mut arm_env, old_env, old_tables);
                sync_outer(env, &arm_env, &bound_name);
                return res.map(|v| self.join_match(v, scrutinee, arms, env));
            }
        }
        Err(RuntimeFault::RuntimeError("non-exhaustive match".into()))
    }

    #[inline(never)]
    fn eval_format_str(
        &mut self,
        parts: &[FormatPart],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let mut out = String::new();
        for p in parts {
            match p {
                FormatPart::Lit(s) => out.push_str(s),
                FormatPart::Expr(pe) => {
                    let v = self.eval_expr(pe, env, old_env, old_tables)?;
                    match v {
                        Value::Str(s) => out.push_str(&s),
                        Value::F64(f) => out.push_str(&format!("{}", f)),
                        other => out.push_str(&other.display()),
                    }
                }
            }
        }
        Ok(Value::Str(out))
    }

    #[inline(never)]
    fn eval_vec_lit(
        &mut self,
        elems: &[Expr],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        let mut vals = Vec::with_capacity(elems.len());
        for el in elems {
            vals.push(self.eval_expr(el, env, old_env, old_tables)?);
        }
        match vals.first() {
            Some(Value::F64(_)) => {
                let id = self.world.vec_f64s.len();
                self.world.vec_f64s.push(
                    vals.into_iter()
                        .map(|v| v.as_f64().unwrap_or(0.0))
                        .collect(),
                );
                Ok(Value::VecF64Handle(id))
            }
            Some(Value::Str(_)) => {
                let id = self.world.vec_strs.len();
                self.world.vec_strs.push(
                    vals.into_iter()
                        .map(|v| match v {
                            Value::Str(s) => s,
                            o => o.display(),
                        })
                        .collect(),
                );
                Ok(Value::VecStrHandle(id))
            }
            Some(Value::Struct(_, _)) | Some(Value::Variant(_, _, _)) => {
                let id = self.world.vec_structs.len();
                self.world.vec_structs.push(vals);
                Ok(Value::VecStructHandle(id))
            }
            _ => {
                let id = self.world.vecs.len();
                self.world.vecs.push(
                    vals.into_iter()
                        .map(|v| v.as_i128().unwrap_or(0) as u64)
                        .collect(),
                );
                Ok(Value::VecHandle(id))
            }
        }
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn eval_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        expr: &Expr,
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        if op == BinOp::And {
            let l = self.eval_expr(lhs, env, old_env, old_tables)?;
            if l.as_bool() == Some(false) {
                return Ok(Value::Bool(false));
            }
            return self.eval_expr(rhs, env, old_env, old_tables);
        }
        if op == BinOp::Or {
            let l = self.eval_expr(lhs, env, old_env, old_tables)?;
            if l.as_bool() == Some(true) {
                return Ok(Value::Bool(true));
            }
            return self.eval_expr(rhs, env, old_env, old_tables);
        }
        let l = self.eval_expr(lhs, env, old_env, old_tables)?;
        let r = self.eval_expr(rhs, env, old_env, old_tables)?;
        let is_float = matches!(l, Value::F64(_)) || matches!(r, Value::F64(_));
        if is_float {
            let lf = l.as_f64().unwrap_or(0.0);
            let rf = r.as_f64().unwrap_or(0.0);
            return match op {
                BinOp::Eq => Ok(Value::Bool((lf - rf).abs() < 1e-12)),
                BinOp::Ne => Ok(Value::Bool((lf - rf).abs() >= 1e-12)),
                BinOp::Lt => Ok(Value::Bool(lf < rf)),
                BinOp::Le => Ok(Value::Bool(lf <= rf)),
                BinOp::Gt => Ok(Value::Bool(lf > rf)),
                BinOp::Ge => Ok(Value::Bool(lf >= rf)),
                BinOp::Add => Ok(Value::F64(lf + rf)),
                BinOp::Sub => Ok(Value::F64(lf - rf)),
                BinOp::Mul => Ok(Value::F64(lf * rf)),
                BinOp::Div => Ok(Value::F64(lf / rf)),
                BinOp::Mod => Ok(Value::F64(lf % rf)),
                _ => Err(RuntimeFault::RuntimeError(format!(
                    "unsupported float op {}",
                    op.as_str()
                ))),
            };
        }
        let (l, r) = same_int_ty(l, r);
        match op {
            BinOp::Eq => Ok(Value::Bool(values_eq(&l, &r))),
            BinOp::Ne => Ok(Value::Bool(!values_eq(&l, &r))),
            BinOp::Lt => Ok(Value::Bool(l.as_i128() < r.as_i128())),
            BinOp::Le => Ok(Value::Bool(l.as_i128() <= r.as_i128())),
            BinOp::Gt => Ok(Value::Bool(l.as_i128() > r.as_i128())),
            BinOp::Ge => Ok(Value::Bool(l.as_i128() >= r.as_i128())),
            BinOp::Add => eval_arith_add(&l, &r, &fmt::format_expr(expr)),
            BinOp::Sub => eval_arith_sub(&l, &r, &fmt::format_expr(expr)),
            BinOp::Mul => eval_arith_mul(&l, &r, &fmt::format_expr(expr)),
            BinOp::WrapAdd => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_add(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_add(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::WrapSub => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_sub(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_sub(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::WrapMul => {
                let is_i64 = matches!(l, Value::I64(_)) || matches!(r, Value::I64(_));
                if is_i64 {
                    Ok(Value::I64(
                        (l.as_i128().unwrap_or(0) as i64)
                            .wrapping_mul(r.as_i128().unwrap_or(0) as i64),
                    ))
                } else {
                    Ok(Value::U64(
                        (l.as_i128().unwrap_or(0) as u64)
                            .wrapping_mul(r.as_i128().unwrap_or(0) as u64),
                    ))
                }
            }
            BinOp::Div => eval_arith_div(&l, &r, &fmt::format_expr(expr)),
            BinOp::Mod => eval_arith_mod(&l, &r, &fmt::format_expr(expr)),
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                Ok(eval_bitwise(op, &l, &r))
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    #[inline(never)]
    fn eval_call(
        &mut self,
        callee: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        if (callee == "secret" || callee == "taint") && args.len() == 1 {
            return self.eval_expr(&args[0].expr, env, old_env, old_tables);
        }
        if let Some(Value::ClosureVal(cparams, cbody, captured)) = env.get(callee).cloned() {
            let mut eval_args = Vec::with_capacity(args.len());
            for a in args {
                eval_args.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
            }
            let mut cenv = captured;
            for (p, v) in cparams.into_iter().zip(eval_args) {
                cenv.insert(p, v);
            }
            return self.eval_own_body(&cbody, &mut cenv, old_env, old_tables);
        }
        if callee == "assert" && args.len() == 1 {
            let v = self.eval_expr(&args[0].expr, env, old_env, old_tables)?;
            if v.as_bool() != Some(true) {
                return Err(RuntimeFault::AssertionFailed(fmt::format_expr(
                    &args[0].expr,
                )));
            }
            return Ok(Value::Unit);
        }
        if callee == "assert_eq" && args.len() == 2 {
            let a = self.eval_expr(&args[0].expr, env, old_env, old_tables)?;
            let b = self.eval_expr(&args[1].expr, env, old_env, old_tables)?;
            if !values_eq(&a, &b) {
                return Err(RuntimeFault::AssertionFailed(format!(
                    "assert_eq failed: left = {}, right = {}",
                    a.display(),
                    b.display()
                )));
            }
            return Ok(Value::Unit);
        }
        let mut evaluated = Vec::with_capacity(args.len());
        let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
        for (idx, a) in args.iter().enumerate() {
            evaluated.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
            if a.mode == ParamMode::Mut {
                if let Some((root, fields)) = extract_mut_target(&a.expr) {
                    mut_targets.push((idx, root, fields));
                }
            }
        }
        let extern_ret_ty = self
            .types
            .extern_fn(callee)
            .filter(|ef| ef.trusted_stdlib || !self.fns.contains_key(callee))
            .map(|ef| ef.ret_ty.clone());
        if let Some(ret_ty) = extern_ret_ty {
            if let Some(res) = crate::stdlib::call_extern_runtime(
                callee,
                &evaluated,
                self.module,
                &mut self.world,
                &mut self.resources,
            ) {
                return res.map(|v| self.conform(v, &ret_ty));
            }
        }
        if !self.fns.contains_key(callee) && (callee == "labs" || callee == "abs") {
            let v = evaluated.first().and_then(|x| x.as_i128()).unwrap_or(0);
            return Ok(Value::I64(v.unsigned_abs() as i64));
        }
        let res = self.call_fn(callee, &mut evaluated)?;
        for (idx, root, fields) in mut_targets {
            write_back_mut_target(env, &root, &fields, evaluated[idx].clone());
        }
        Ok(res)
    }

    #[inline(never)]
    fn eval_method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        env: &mut BTreeMap<String, Value>,
        old_env: Option<&BTreeMap<String, Value>>,
        old_tables: Option<&BTreeMap<String, Vec<BTreeMap<String, Value>>>>,
    ) -> Result<Value, RuntimeFault> {
        // Zero-cost higher-order Vec combinators (`v.map(|x| ...)`, `v.filter(|x| ...)`, `v.fold(init, |a, x| ...)`)
        if let Some(Value::VecHandle(vid)) = env.get(receiver).cloned() {
            if matches!(method, "map" | "filter" | "fold") {
                let items = self.world.vecs.get(vid).cloned().unwrap_or_default();
                return match method {
                    "map" => {
                        let Some(Expr::Closure { params, body, .. }) =
                            args.first().map(|a| &a.expr)
                        else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.map expects a closure `|x| expr`".into(),
                            ));
                        };
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        let mut out_vec = Vec::with_capacity(items.len());
                        for val in items {
                            let mut cenv = env.clone();
                            cenv.insert(p.clone(), Value::U64(val));
                            let res = self.eval_own_body(body, &mut cenv, old_env, old_tables)?;
                            out_vec.push(res.as_i128().unwrap_or(0) as u64);
                        }
                        let new_id = self.world.vecs.len();
                        self.world.vecs.push(out_vec);
                        Ok(Value::VecHandle(new_id))
                    }
                    "filter" => {
                        let Some(Expr::Closure { params, body, .. }) =
                            args.first().map(|a| &a.expr)
                        else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.filter expects a closure `|x| pred`".into(),
                            ));
                        };
                        let p = params.first().cloned().unwrap_or_else(|| "x".into());
                        let mut out_vec = Vec::new();
                        for val in items {
                            let mut cenv = env.clone();
                            cenv.insert(p.clone(), Value::U64(val));
                            let keep = matches!(
                                self.eval_own_body(body, &mut cenv, old_env, old_tables)?,
                                Value::Bool(true)
                            );
                            if keep {
                                out_vec.push(val);
                            }
                        }
                        let new_id = self.world.vecs.len();
                        self.world.vecs.push(out_vec);
                        Ok(Value::VecHandle(new_id))
                    }
                    "fold" => {
                        let init = if let Some(a0) = args.first() {
                            self.eval_expr(&a0.expr, env, old_env, old_tables)?
                                .as_i128()
                                .unwrap_or(0) as u64
                        } else {
                            0
                        };
                        let Some(Expr::Closure { params, body, .. }) = args.get(1).map(|a| &a.expr)
                        else {
                            return Err(RuntimeFault::RuntimeError(
                                "Vec.fold expects `(init, |acc, x| expr)`".into(),
                            ));
                        };
                        let ap = params.first().cloned().unwrap_or_else(|| "acc".into());
                        let xp = params.get(1).cloned().unwrap_or_else(|| "x".into());
                        let mut acc = init;
                        for val in items {
                            let mut cenv = env.clone();
                            cenv.insert(ap.clone(), Value::U64(acc));
                            cenv.insert(xp.clone(), Value::U64(val));
                            acc = self
                                .eval_own_body(body, &mut cenv, old_env, old_tables)?
                                .as_i128()
                                .unwrap_or(0) as u64;
                        }
                        Ok(Value::U64(acc))
                    }
                    _ => unreachable!(),
                };
            }
        }
        // Declarative columnar ops pass column name as first ident arg
        if self.tables_def.contains_key(receiver)
            && matches!(
                method,
                "sum" | "add_all" | "map_gpu" | "map_reduce_sum_gpu" | "gpu_apply" | "gpu_apply2"
            )
        {
            let col_name = match args.first().map(|a| &a.expr) {
                Some(Expr::Var(n, _)) => n.clone(),
                _ => return Err(RuntimeFault::RuntimeError("expected column name".into())),
            };
            match method {
                "sum" => {
                    let mut total: u64 = 0;
                    if let Some(rows) = self.world.tables.get(receiver) {
                        for r in rows {
                            let v = r.get(&col_name).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            total = total.wrapping_add(v);
                        }
                    }
                    return Ok(Value::U64(total));
                }
                "add_all" => {
                    let delta = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                v.update_bits(|n| n.wrapping_add(delta));
                            }
                        }
                    }
                    return Ok(Value::Unit);
                }
                "map_gpu" => {
                    let mul = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(1) as u64;
                    let add = self
                        .eval_expr(&args[2].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                v.update_bits(|n| n.wrapping_mul(mul).wrapping_add(add));
                            }
                        }
                    }
                    return Ok(Value::Unit);
                }
                "map_reduce_sum_gpu" => {
                    let mul = self
                        .eval_expr(&args[1].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(1) as u64;
                    let add = self
                        .eval_expr(&args[2].expr, env, old_env, old_tables)?
                        .as_i128()
                        .unwrap_or(0) as u64;
                    let mut total: u64 = 0;
                    if let Some(rows) = self.world.tables.get_mut(receiver) {
                        for r in rows {
                            if let Some(v) = r.get_mut(&col_name) {
                                let n = v.update_bits(|n| n.wrapping_mul(mul).wrapping_add(add));
                                total = total.wrapping_add(n);
                            }
                        }
                    }
                    return Ok(Value::U64(total));
                }
                "gpu_apply" => {
                    let gpu_fn = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply expects @gpu fn name".into(),
                            ))
                        }
                    };
                    let extra_arg = if let Some(a2) = args.get(2) {
                        Some(self.eval_expr(&a2.expr, env, old_env, old_tables)?)
                    } else {
                        None
                    };
                    let n = self
                        .world
                        .tables
                        .get(receiver)
                        .map(|r| r.len())
                        .unwrap_or(0);
                    for idx in 0..n {
                        let cur_val = self.world.tables[receiver][idx]
                            .get(&col_name)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let mut cargs = match &extra_arg {
                            Some(ea) => vec![cur_val, ea.clone()],
                            None => vec![cur_val],
                        };
                        let new_val = self.call_fn(&gpu_fn, &mut cargs)?;
                        if let Some(rows) = self.world.tables.get_mut(receiver) {
                            let new_val = keep_int_ty(rows[idx].get(&col_name), new_val);
                            rows[idx].insert(col_name.clone(), new_val);
                        }
                    }
                    return Ok(Value::Unit);
                }
                "gpu_apply2" => {
                    let col_b = match args.get(1).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply2 expects second column name".into(),
                            ))
                        }
                    };
                    let gpu_fn = match args.get(2).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(RuntimeFault::RuntimeError(
                                "gpu_apply2 expects @gpu fn name".into(),
                            ))
                        }
                    };
                    let extra_arg = if let Some(a3) = args.get(3) {
                        Some(self.eval_expr(&a3.expr, env, old_env, old_tables)?)
                    } else {
                        None
                    };
                    let n = self
                        .world
                        .tables
                        .get(receiver)
                        .map(|r| r.len())
                        .unwrap_or(0);
                    for idx in 0..n {
                        let va = self.world.tables[receiver][idx]
                            .get(&col_name)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let vb = self.world.tables[receiver][idx]
                            .get(&col_b)
                            .cloned()
                            .unwrap_or(Value::U64(0));
                        let mut cargs = match &extra_arg {
                            Some(ea) => vec![va, vb, ea.clone()],
                            None => vec![va, vb],
                        };
                        let new_val = self.call_fn(&gpu_fn, &mut cargs)?;
                        if let Some(rows) = self.world.tables.get_mut(receiver) {
                            let new_val = keep_int_ty(rows[idx].get(&col_name), new_val);
                            rows[idx].insert(col_name.clone(), new_val);
                        }
                    }
                    return Ok(Value::Unit);
                }
                _ => unreachable!(),
            }
        }
        let mut eval_args = Vec::new();
        for a in args {
            eval_args.push(self.eval_expr(&a.expr, env, old_env, old_tables)?);
        }
        match (receiver, method) {
            ("Str", "len") => {
                let s = match eval_args.first() {
                    Some(Value::Str(s)) => s.len() as u64,
                    _ => 0,
                };
                Ok(Value::U64(s))
            }
            ("Str", "eq") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(a)), Some(Value::Str(b))) if a == b
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "contains") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(a)), Some(Value::Str(b))) if a.contains(b.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "concat") => {
                let out = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(a)), Some(Value::Str(b))) => format!("{}{}", a, b),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "to_u64") => {
                let v = match eval_args.first() {
                    Some(Value::Str(s)) => s.trim().parse::<u64>().unwrap_or(0),
                    _ => 0,
                };
                Ok(Value::U64(v))
            }
            ("Str", "slice") => {
                let s = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let start = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let end = eval_args.get(2).and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let bytes = s.as_bytes();
                let out = if start >= bytes.len() || end <= start {
                    String::new()
                } else {
                    String::from_utf8_lossy(&bytes[start..end.min(bytes.len())]).into_owned()
                };
                Ok(Value::Str(out))
            }
            ("Str", "trim") => {
                let out = match eval_args.first() {
                    Some(Value::Str(s)) => s.trim().to_string(),
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Str", "starts_with") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(s)), Some(Value::Str(p))) if s.starts_with(p.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "ends_with") => {
                let ok = matches!(
                    (eval_args.first(), eval_args.get(1)),
                    (Some(Value::Str(s)), Some(Value::Str(p))) if s.ends_with(p.as_str())
                );
                Ok(Value::Bool(ok))
            }
            ("Str", "replace") => {
                let out = match (eval_args.first(), eval_args.get(1), eval_args.get(2)) {
                    (Some(Value::Str(s)), Some(Value::Str(from)), Some(Value::Str(to))) => {
                        if from.is_empty() {
                            s.clone()
                        } else {
                            s.replace(from.as_str(), to.as_str())
                        }
                    }
                    _ => String::new(),
                };
                Ok(Value::Str(out))
            }
            ("Time", "now_ms") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_time_now_ms()
            })),
            ("Time", "now_ns") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_time_now_ns()
            })),
            ("Fs", "read_text") => {
                let p = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
            }
            ("Fs", "write_text") => {
                let ok = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(p)), Some(Value::Str(c))) => std::fs::write(p, c).is_ok(),
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Str", "byte_at") => {
                let b = match (eval_args.first(), eval_args.get(1)) {
                    (Some(Value::Str(s)), Some(v)) => {
                        let idx = v.as_i128().unwrap_or(0) as usize;
                        s.as_bytes().get(idx).copied().unwrap_or(0) as u64
                    }
                    _ => 0,
                };
                Ok(Value::U64(b))
            }
            ("Str", "eq_slice") => {
                let ok = match (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                ) {
                    (Some(Value::Str(src)), Some(st), Some(ln), Some(Value::Str(lit))) => {
                        let s = st.as_i128().unwrap_or(0) as usize;
                        let l = ln.as_i128().unwrap_or(0) as usize;
                        src.as_bytes()
                            .get(s..s.saturating_add(l))
                            .map(|sl| sl == lit.as_bytes())
                            .unwrap_or(false)
                    }
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Str", "slice_eq") => {
                let ok = match (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                    eval_args.get(4),
                ) {
                    (Some(Value::Str(src)), Some(s1), Some(l1), Some(s2), Some(l2)) => {
                        let a = s1.as_i128().unwrap_or(0) as usize;
                        let al = l1.as_i128().unwrap_or(0) as usize;
                        let b = s2.as_i128().unwrap_or(0) as usize;
                        let bl = l2.as_i128().unwrap_or(0) as usize;
                        match (
                            src.as_bytes().get(a..a.saturating_add(al)),
                            src.as_bytes().get(b..b.saturating_add(bl)),
                        ) {
                            (Some(x), Some(y)) => x == y,
                            _ => false,
                        }
                    }
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            ("Io", "argc") => Ok(Value::U64(self.world.cli_args.len() as u64)),
            ("Io", "arg") => {
                let idx = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                Ok(Value::Str(
                    self.world.cli_args.get(idx).cloned().unwrap_or_default(),
                ))
            }
            ("Io", "read_file") => {
                let p = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
            }
            ("Io", "read_sibling") => {
                if let (Some(Value::Str(bp)), Some(Value::Str(src)), Some(st), Some(ln)) = (
                    eval_args.first(),
                    eval_args.get(1),
                    eval_args.get(2),
                    eval_args.get(3),
                ) {
                    let s = st.as_i128().unwrap_or(0) as usize;
                    let l = ln.as_i128().unwrap_or(0) as usize;
                    let name = src.get(s..s.saturating_add(l)).unwrap_or("");
                    let dir = std::path::Path::new(bp)
                        .parent()
                        .unwrap_or_else(|| std::path::Path::new(""));
                    let p = dir.join(format!("{}.ax", name));
                    Ok(Value::Str(std::fs::read_to_string(p).unwrap_or_default()))
                } else {
                    Ok(Value::Str(String::new()))
                }
            }
            ("Io", "check_z3_buf") => Ok(Value::U64(2)),
            ("Out", "reset") => {
                self.world.out_buf.clear();
                Ok(Value::Unit)
            }
            ("Out", "str") => {
                if let Some(Value::Str(s)) = eval_args.first() {
                    self.world.out_buf.push_str(s);
                }
                Ok(Value::Unit)
            }
            ("Out", "u64") => {
                let v = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                self.world.out_buf.push_str(&v.to_string());
                Ok(Value::Unit)
            }
            ("Out", "byte") => {
                let b = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u8;
                self.world.out_buf.push(b as char);
                Ok(Value::Unit)
            }
            ("Out", "snapshot") => Ok(Value::Str(self.world.out_buf.clone())),
            ("Out", "sign_macho") | ("Out", "append_cert") => Ok(Value::Unit),
            ("Out", "slice") => {
                if let (Some(Value::Str(src)), Some(st), Some(ln)) =
                    (eval_args.first(), eval_args.get(1), eval_args.get(2))
                {
                    let s = st.as_i128().unwrap_or(0) as usize;
                    let l = ln.as_i128().unwrap_or(0) as usize;
                    if let Some(sub) = src.get(s..s.saturating_add(l)) {
                        self.world.out_buf.push_str(sub);
                    }
                }
                Ok(Value::Unit)
            }
            ("Out", "len") => Ok(Value::U64(self.world.out_buf.len() as u64)),
            ("Out", "write_file") | ("Out", "write_exec_file") => {
                let ok = match eval_args.first() {
                    Some(Value::Str(p)) => std::fs::write(p, &self.world.out_buf).is_ok(),
                    _ => false,
                };
                Ok(Value::Bool(ok))
            }
            (tbl, "clear") if self.tables_def.contains_key(tbl) => {
                if let Some(rows) = self.world.tables.get_mut(tbl) {
                    rows.clear();
                }
                Ok(Value::Unit)
            }
            ("Clock", "now") => Ok(Value::U64(self.world.now())),
            ("Clock", "elapsed_us") => Ok(Value::U64(self.world.now())),
            ("Net", "node_id") => Ok(Value::U64(self.world.node_id)),
            ("Net", "http_serve") => {
                let port = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let body = match eval_args.get(1) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "OK",
                };
                let cbody = CString::new(body).unwrap_or_default();
                let bound = unsafe {
                    crate::backend::jit_rt::axiom_net_http_serve_bg(port, cbody.as_ptr())
                };
                Ok(Value::U64(bound))
            }
            ("Net", "http_get") => {
                let host = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "127.0.0.1",
                };
                let port = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(80) as u64;
                let path = match eval_args.get(2) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "/",
                };
                let ch = CString::new(host).unwrap_or_default();
                let cp = CString::new(path).unwrap_or_default();
                let ptr = unsafe {
                    crate::backend::jit_rt::axiom_net_http_get(ch.as_ptr(), port, cp.as_ptr())
                };
                let resp = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
                };
                Ok(Value::Str(resp))
            }
            ("Net", "http_post") => {
                let host = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "127.0.0.1",
                };
                let port = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(80) as u64;
                let path = match eval_args.get(2) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "/",
                };
                let body = match eval_args.get(3) {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let ch = CString::new(host).unwrap_or_default();
                let cp = CString::new(path).unwrap_or_default();
                let cb = CString::new(body).unwrap_or_default();
                let ptr = unsafe {
                    crate::backend::jit_rt::axiom_net_http_post(
                        ch.as_ptr(),
                        port,
                        cp.as_ptr(),
                        cb.as_ptr(),
                    )
                };
                let resp = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
                };
                Ok(Value::Str(resp))
            }
            ("Net", "send") if eval_args.len() >= 3 => {
                let dst = eval_args[0].as_i128().unwrap_or(0) as u64;
                let kind = eval_args[1].as_i128().unwrap_or(0) as u64;
                let payload = eval_args[2].as_i128().unwrap_or(0) as u64;
                let msg_id = if let Some(a3) = eval_args.get(3) {
                    a3.as_i128().unwrap_or(0) as u64
                } else {
                    let id = self.world.next_msg_id;
                    self.world.next_msg_id += 1;
                    (self.world.node_id << 32) | id
                };
                self.world.outbox.push(NetMessage {
                    src: self.world.node_id,
                    dst,
                    kind,
                    payload,
                    msg_id,
                });
                Ok(Value::Unit)
            }
            ("Rand", "next_u64") => Ok(Value::U64(self.world.next_u64())),
            ("Rand", "range") if eval_args.len() == 2 => {
                let lo = eval_args[0].as_i128().unwrap_or(0) as u64;
                let hi = eval_args[1].as_i128().unwrap_or(1) as u64;
                let span = hi.saturating_sub(lo).max(1);
                Ok(Value::U64(lo + (self.world.next_u64() % span)))
            }
            ("Console", "print") => {
                let line = eval_args
                    .iter()
                    .map(|v| match v {
                        Value::Str(s) => s.clone(),
                        other => other.display(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                self.world.console_out.push(line);
                Ok(Value::Unit)
            }
            ("AuditLog", "record") => {
                let entry = eval_args
                    .iter()
                    .map(|v| v.display())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.world.audit_log.push(entry);
                Ok(Value::U64(self.world.audit_log.len() as u64))
            }
            (tbl, "insert") if self.tables_def.contains_key(tbl) => {
                let tdef = self.tables_def[tbl];
                let row = if eval_args.len() == 1 {
                    if let Value::Struct(_, fs) = &eval_args[0] {
                        fs.clone()
                    } else {
                        let mut m = BTreeMap::new();
                        if let Some(f0) = tdef.fields.first() {
                            m.insert(f0.name.clone(), eval_args[0].clone());
                        }
                        m
                    }
                } else {
                    let mut m = BTreeMap::new();
                    for (fdef, val) in tdef.fields.iter().zip(eval_args) {
                        m.insert(fdef.name.clone(), val);
                    }
                    m
                };
                let mut row = row;
                for col in &tdef.fields {
                    if let Some(v) = row.remove(&col.name) {
                        let v = self.conform(v, &col.ty);
                        row.insert(col.name.clone(), v);
                    }
                }
                let rows = self.world.tables.entry(tbl.to_string()).or_default();
                let id = rows.len() as u64;
                rows.push(row);
                Ok(Value::Key(tbl.to_string(), id))
            }
            (tbl, "len") if self.tables_def.contains_key(tbl) => {
                let n = self.world.tables.get(tbl).map(|r| r.len()).unwrap_or(0);
                Ok(Value::U64(n as u64))
            }
            (tbl, "reserve") if self.tables_def.contains_key(tbl) => {
                let cap = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                self.world
                    .tables
                    .entry(tbl.to_string())
                    .or_default()
                    .reserve(cap);
                Ok(Value::Unit)
            }
            (tbl, "fill_seq") if self.tables_def.contains_key(tbl) => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let start = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let tdef = self.tables_def[tbl];
                let mut filled = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let mut row = BTreeMap::new();
                    for col in &tdef.fields {
                        let v = match col.ty {
                            TypeExpr::Str => Value::Str(String::new()),
                            TypeExpr::Bool => Value::Bool(false),
                            _ => self.conform(Value::U64(start + i), &col.ty),
                        };
                        row.insert(col.name.clone(), v);
                    }
                    filled.push(row);
                }
                let rows = self.world.tables.entry(tbl.to_string()).or_default();
                rows.append(&mut filled);
                Ok(Value::Unit)
            }
            ("Gpu", "matmul_f32") | ("Gpu", "matmul_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                // Deterministic reference checksum matching Metal simdgroup_float8x8 kernel
                let mut sum = 0.0f64;
                for i in 0..n {
                    for k in 0..n {
                        let a = (((i + k) % 7) as f32) * 0.25f32;
                        for j in 0..n {
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            sum += (a * b) as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "matmul_f16_relu") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        let v = acc - 0.5f32;
                        if v > 0.0f32 {
                            sum += v as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "matmul_f16_gelu") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let gelu = |x: f32| -> f32 {
                    let u = (0.797_884_6_f32 * (x + 0.044715f32 * x * x * x)).clamp(-10.0, 10.0);
                    0.5 * x * (1.0 + u.tanh())
                };
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        sum += gelu(acc * 0.05 - 1.0) as f64;
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "rmsnorm") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                if n == 0 {
                    return Ok(Value::F64(0.0));
                }
                let mut sq_sum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 13) + 1) as f64 * 0.25;
                    sq_sum += v * v;
                }
                let inv_rms = 1.0 / (sq_sum / (n as f64) + 1e-5).sqrt();
                let mut sum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 13) + 1) as f64 * 0.25;
                    sum += v * inv_rms;
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "mlp_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let gelu = |x: f32| -> f32 {
                    let u = (0.797_884_6_f32 * (x + 0.044715f32 * x * x * x)).clamp(-10.0, 10.0);
                    0.5 * x * (1.0 + u.tanh())
                };
                let mut h = vec![0.0f32; n * n];
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let a = (((i + k) % 7) as f32) * 0.25f32;
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += a * b;
                        }
                        h[i * n + j] = (gelu(acc * 0.05 - 1.0) * 0.5).clamp(-32.0, 32.0);
                    }
                }
                let mut sum = 0.0f64;
                for i in 0..n {
                    for j in 0..n {
                        let mut acc = 0.0f32;
                        for k in 0..n {
                            let b = (((k + 2 * j) % 5) as f32) * 0.25f32;
                            acc += h[i * n + k] * b;
                        }
                        let v = acc - 0.5f32;
                        if v > 0.0f32 {
                            sum += v as f64;
                        }
                    }
                }
                Ok(Value::F64(sum))
            }
            ("Gpu", "softmax") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                if n == 0 {
                    return Ok(Value::F64(0.0));
                }
                let mut mx = f64::NEG_INFINITY;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    if v > mx {
                        mx = v;
                    }
                }
                let mut denom = 0.0f64;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    denom += (v - mx).exp();
                }
                let mut psum = 0.0f64;
                for i in 0..n {
                    let v = ((i % 17) as f64 - 8.0) * 0.25;
                    psum += (v - mx).exp() / denom;
                }
                Ok(Value::F64(psum))
            }
            ("Gpu", "flash_attention_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as usize;
                let d_dim = 64usize;
                let mut total = 0.0f64;
                for i in 0..n {
                    let mut m_i = -1e30f64;
                    let mut l_i = 0.0f64;
                    let mut o_row = [0.0f64; 64];
                    for j in 0..n {
                        let mut dot = 0.0f64;
                        for d in 0..d_dim {
                            let qv = ((i + d) % 7) as f64 * 0.125;
                            let kv = ((j * 2 + d) % 5) as f64 * 0.125;
                            dot += qv * kv;
                        }
                        let s = dot * 0.125;
                        let m_new = s.max(m_i);
                        let alpha = (m_i - m_new).exp();
                        let beta = (s - m_new).exp();
                        l_i = l_i * alpha + beta;
                        for (d, slot) in o_row.iter_mut().enumerate() {
                            let vv = ((j + d * 3) % 9) as f64 * 0.125;
                            *slot = *slot * alpha + beta * vv;
                        }
                        m_i = m_new;
                    }
                    if l_i > 0.0 {
                        for &ov in &o_row {
                            total += ov / l_i;
                        }
                    }
                }
                Ok(Value::F64(total))
            }
            ("Gpu", "transformer_block_f16") => {
                let n = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let res = unsafe { crate::backend::jit_rt::axiom_gpu_transformer_block_f16(n) };
                Ok(Value::F64(res))
            }
            ("Gpu", "gemv_q4_f16") => {
                let rows = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let cols = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let res = unsafe { crate::backend::jit_rt::axiom_gpu_gemv_q4_f16(rows, cols) };
                Ok(Value::F64(res))
            }
            ("Vec", "new") => {
                let id = self.world.vecs.len();
                self.world.vecs.push(Vec::new());
                Ok(Value::VecHandle(id))
            }
            ("Vec", "new_f64") => {
                let id = self.world.vec_f64s.len();
                self.world.vec_f64s.push(Vec::new());
                Ok(Value::VecF64Handle(id))
            }
            ("Vec", "new_str") => {
                let id = self.world.vec_strs.len();
                self.world.vec_strs.push(Vec::new());
                Ok(Value::VecStrHandle(id))
            }
            (recv, "new") if recv.starts_with("Vec<") && recv.ends_with('>') => match recv {
                "Vec<u64>" => {
                    let id = self.world.vecs.len();
                    self.world.vecs.push(Vec::new());
                    Ok(Value::VecHandle(id))
                }
                "Vec<f64>" => {
                    let id = self.world.vec_f64s.len();
                    self.world.vec_f64s.push(Vec::new());
                    Ok(Value::VecF64Handle(id))
                }
                "Vec<str>" => {
                    let id = self.world.vec_strs.len();
                    self.world.vec_strs.push(Vec::new());
                    Ok(Value::VecStrHandle(id))
                }
                _ => {
                    let id = self.world.vec_structs.len();
                    self.world.vec_structs.push(Vec::new());
                    Ok(Value::VecStructHandle(id))
                }
            },
            ("Map", "new") => {
                let id = self.world.maps.len();
                self.world.maps.push(BTreeMap::new());
                Ok(Value::MapHandle(id))
            }
            ("Map", "new_str") | ("StrMap", "new") => {
                let id = self.world.smaps.len();
                self.world.smaps.push(BTreeMap::new());
                Ok(Value::StrMapHandle(id))
            }
            (recv, "new") if recv.starts_with("Map<") && recv.ends_with('>') => {
                let map = if recv.starts_with("Map<str,") {
                    let id = self.world.smaps.len();
                    self.world.smaps.push(BTreeMap::new());
                    Value::StrMapHandle(id)
                } else {
                    let id = self.world.maps.len();
                    self.world.maps.push(BTreeMap::new());
                    Value::MapHandle(id)
                };
                Ok(self.conform(map, &TypeExpr::Named(recv.to_string())))
            }
            ("Channel", "new") => {
                let id = self.world.chans.len();
                self.world.chans.push(VecDeque::new());
                Ok(Value::ChanHandle(id))
            }
            (recv, "new") if recv.starts_with("Channel<") && recv.ends_with('>') => {
                let id = self.world.chans.len();
                self.world.chans.push(VecDeque::new());
                Ok(self.conform(Value::ChanHandle(id), &TypeExpr::Named(recv.to_string())))
            }
            ("Task", "join_all") => Ok(Value::Unit),
            ("Tensor", "zeros") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_zeros(r, c) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "fill") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let val = eval_args.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_fill(r, c, val) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "arange") => {
                let r = eval_args.first().and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let c = eval_args.get(1).and_then(|v| v.as_i128()).unwrap_or(0) as u64;
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_arange(r, c) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Tensor", "load_gguf") => {
                let path = match eval_args.first() {
                    Some(Value::Str(s)) => s.as_str(),
                    _ => "",
                };
                let cp = CString::new(path).unwrap_or_default();
                let p = unsafe { crate::backend::jit_rt::axiom_tensor_load_gguf(cp.as_ptr()) };
                Ok(Value::TensorPtr(p as usize))
            }
            ("Arena", "freed_bytes") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_arena_freed_bytes()
            })),
            ("Mem", "live_allocs") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_mem_live_allocs()
            })),
            ("Mem", "freed_allocs") => Ok(Value::U64(unsafe {
                crate::backend::jit_rt::axiom_mem_freed_allocs()
            })),
            _ => {
                if method == "__drop" {
                    if let Some(val) = env.get(receiver).cloned() {
                        if let Value::TensorPtr(p) = val {
                            unsafe { crate::backend::jit_rt::axiom_tensor_drop(p as *mut c_void) }
                        }
                        return Ok(Value::Unit);
                    }
                }
                if let Some(Value::VecHandle(vid)) = env.get(receiver).cloned() {
                    let vec =
                        self.world.vecs.get_mut(vid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Vec handle".into())
                        })?;
                    return match method {
                        "push" => {
                            let v = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            vec.push(v);
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val = *vec.get(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec index {} out of bounds (len={})",
                                    idx,
                                    vec.len()
                                ))
                            })?;
                            Ok(Value::U64(val))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let val =
                                eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let vlen = vec.len();
                            let slot = vec.get_mut(idx).ok_or_else(|| {
                                RuntimeFault::RuntimeError(format!(
                                    "Vec set index {} out of bounds (len={})",
                                    idx, vlen
                                ))
                            })?;
                            *slot = val;
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "pop" => Ok(Value::U64(vec.pop().unwrap_or(0))),
                        "sum" => Ok(Value::U64(vec.iter().copied().sum())),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::MapHandle(mid)) = env.get(receiver).cloned() {
                    let map =
                        self.world.maps.get_mut(mid).ok_or_else(|| {
                            RuntimeFault::RuntimeError("invalid Map handle".into())
                        })?;
                    return match method {
                        "set" => {
                            let k = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let v = eval_args.get(1).cloned().unwrap_or(Value::U64(0));
                            map.insert(k, v);
                            Ok(Value::Unit)
                        }
                        "get" => {
                            let k = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let stored = map.get(&k).cloned();
                            Ok(self.world.element(Container::Map(mid), stored))
                        }
                        "has" => {
                            let k = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::Bool(map.contains_key(&k)))
                        }
                        "len" => Ok(Value::U64(map.len() as u64)),
                        "remove" => {
                            let k = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::Bool(map.remove(&k).is_some()))
                        }
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Map method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecF64Handle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_f64s.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<f64> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            let v = eval_args.first().and_then(|x| x.as_f64()).unwrap_or(0.0);
                            vec.push(v);
                            Ok(Value::Unit)
                        }
                        "get" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(Value::F64(*vec.get(idx).unwrap_or(&0.0)))
                        }
                        "set" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let v = eval_args.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0);
                            if let Some(slot) = vec.get_mut(idx) {
                                *slot = v;
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "sum" => Ok(Value::F64(vec.iter().copied().sum())),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<f64> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecStrHandle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_strs.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<str> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            let s = match eval_args.first() {
                                Some(Value::Str(s)) => s.clone(),
                                _ => String::new(),
                            };
                            vec.push(s);
                            Ok(Value::Unit)
                        }
                        "get" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(Value::Str(vec.get(idx).cloned().unwrap_or_default()))
                        }
                        "set" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            let s = match eval_args.get(1) {
                                Some(Value::Str(s)) => s.clone(),
                                _ => String::new(),
                            };
                            if let Some(slot) = vec.get_mut(idx) {
                                *slot = s;
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<str> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::VecStructHandle(vid)) = env.get(receiver).cloned() {
                    let vec = self.world.vec_structs.get_mut(vid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Vec<struct> handle".into())
                    })?;
                    return match method {
                        "push" => {
                            if let Some(v) = eval_args.first() {
                                vec.push(v.clone());
                            }
                            Ok(Value::Unit)
                        }
                        "get" | "get_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            Ok(vec.get(idx).cloned().unwrap_or(Value::Unit))
                        }
                        "set" | "set_unchecked" => {
                            let idx =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as usize;
                            if let Some(v) = eval_args.get(1) {
                                if let Some(slot) = vec.get_mut(idx) {
                                    *slot = v.clone();
                                }
                            }
                            Ok(Value::Unit)
                        }
                        "len" => Ok(Value::U64(vec.len() as u64)),
                        "__drop" => Ok(Value::Unit),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Vec<struct> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::StrMapHandle(mid)) = env.get(receiver).cloned() {
                    let map = self.world.smaps.get_mut(mid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Map<str,V> handle".into())
                    })?;
                    return match method {
                        "set" => {
                            let k = match eval_args.first() {
                                Some(Value::Str(s)) => s.clone(),
                                _ => String::new(),
                            };
                            let v = eval_args.get(1).cloned().unwrap_or(Value::U64(0));
                            map.insert(k, v);
                            Ok(Value::Unit)
                        }
                        "get" => {
                            let k = match eval_args.first() {
                                Some(Value::Str(s)) => s.as_str(),
                                _ => "",
                            };
                            let stored = map.get(k).cloned();
                            Ok(self.world.element(Container::StrMap(mid), stored))
                        }
                        "has" => {
                            let k = match eval_args.first() {
                                Some(Value::Str(s)) => s.as_str(),
                                _ => "",
                            };
                            Ok(Value::Bool(map.contains_key(k)))
                        }
                        "remove" => {
                            let k = match eval_args.first() {
                                Some(Value::Str(s)) => s.as_str(),
                                _ => "",
                            };
                            Ok(Value::Bool(map.remove(k).is_some()))
                        }
                        "len" => Ok(Value::U64(map.len() as u64)),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Map<str,V> method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::ChanHandle(cid)) = env.get(receiver).cloned() {
                    let q = self.world.chans.get_mut(cid).ok_or_else(|| {
                        RuntimeFault::RuntimeError("invalid Channel handle".into())
                    })?;
                    return match method {
                        "send" => {
                            let v = eval_args.first().cloned().unwrap_or(Value::U64(0));
                            q.push_back(v);
                            Ok(Value::Unit)
                        }
                        "recv" => {
                            let sent = q.pop_front();
                            Ok(self.world.element(Container::Chan(cid), sent))
                        }
                        "len" => Ok(Value::U64(q.len() as u64)),
                        "__retain" => Ok(Value::Unit),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Channel method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(Value::TensorPtr(tp)) = env.get(receiver).cloned() {
                    let p = tp as *mut c_void;
                    return match method {
                        "rows" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_rows(p)
                        })),
                        "cols" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_cols(p)
                        })),
                        "get" => {
                            let r = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let c = eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::F64(unsafe {
                                crate::backend::jit_rt::axiom_tensor_get(p, r, c)
                            }))
                        }
                        "set" => {
                            let r = eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let c = eval_args.get(1).and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            let val = eval_args.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0);
                            unsafe { crate::backend::jit_rt::axiom_tensor_set(p, r, c, val) };
                            Ok(Value::Unit)
                        }
                        "sum" => Ok(Value::F64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_sum(p)
                        })),
                        "add" => {
                            let b = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_add(p, b) as usize
                            }))
                        }
                        "matmul" => {
                            let b = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_matmul(p, b) as usize
                            }))
                        }
                        "gelu" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_gelu(p) as usize
                        })),
                        "softmax" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_softmax(p) as usize
                        })),
                        "rmsnorm" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_rmsnorm(p) as usize
                        })),
                        "mse_loss" => {
                            let tgt = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::F64(unsafe {
                                crate::backend::jit_rt::axiom_tensor_mse_loss(p, tgt)
                            }))
                        }
                        "backward_mse" => {
                            let tgt = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_backward_mse(p, tgt) as usize
                            }))
                        }
                        "linear_backward_w" => {
                            let dy = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_linear_backward_w(p, dy)
                                    as usize
                            }))
                        }
                        "sgd_step" => {
                            let g = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            let lr = eval_args.get(1).and_then(|x| x.as_f64()).unwrap_or(0.01);
                            unsafe { crate::backend::jit_rt::axiom_tensor_sgd_step(p, g, lr) };
                            Ok(Value::Unit)
                        }
                        "save_gguf" => {
                            let path = match eval_args.first() {
                                Some(Value::Str(s)) => s.as_str(),
                                _ => "",
                            };
                            let cp = CString::new(path).unwrap_or_default();
                            let ok = unsafe {
                                crate::backend::jit_rt::axiom_tensor_save_gguf(p, cp.as_ptr())
                            };
                            Ok(Value::Bool(ok != 0))
                        }
                        "quantize_q4" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_quantize_q4(p) as usize
                        })),
                        "matmul_q4" => {
                            let xp = match eval_args.first() {
                                Some(Value::TensorPtr(bp)) => *bp as *mut c_void,
                                _ => std::ptr::null_mut(),
                            };
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_matmul_q4(p, xp) as usize
                            }))
                        }
                        "transpose" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_transpose(p) as usize
                        })),
                        "silu" => Ok(Value::TensorPtr(unsafe {
                            crate::backend::jit_rt::axiom_tensor_silu(p) as usize
                        })),
                        "rope" => {
                            let pos =
                                eval_args.first().and_then(|x| x.as_i128()).unwrap_or(0) as u64;
                            Ok(Value::TensorPtr(unsafe {
                                crate::backend::jit_rt::axiom_tensor_rope(p, pos) as usize
                            }))
                        }
                        "argmax" => Ok(Value::U64(unsafe {
                            crate::backend::jit_rt::axiom_tensor_argmax(p)
                        })),
                        _ => Err(RuntimeFault::RuntimeError(format!(
                            "unknown Tensor method '{}'",
                            method
                        ))),
                    };
                }
                if let Some(recv_val) = env.get(receiver).cloned() {
                    let tname = match &recv_val {
                        Value::Struct(n, _) | Value::Variant(n, _, _) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(tn) = tname {
                        let mangled = format!("{}__{}", tn, method);
                        let fallback_mangled = tn
                            .split('<')
                            .next()
                            .filter(|b| *b != tn.as_str())
                            .map(|b| format!("{}__{}", b, method));
                        let target_fn_name = if self.fns.contains_key(&mangled) {
                            Some(mangled)
                        } else {
                            fallback_mangled.filter(|k| self.fns.contains_key(k))
                        };
                        if let Some(fn_key) = target_fn_name {
                            let has_self = self.fns.get(&fn_key).is_some_and(|fd| {
                                fd.params.first().is_some_and(|p| p.name == "self")
                            });
                            if has_self {
                                let mut cargs = Vec::with_capacity(1 + eval_args.len());
                                cargs.push(recv_val);
                                cargs.extend(eval_args);
                                let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
                                for (idx, a) in args.iter().enumerate() {
                                    if a.mode == ParamMode::Mut {
                                        if let Some((root, fields)) = extract_mut_target(&a.expr) {
                                            mut_targets.push((idx + 1, root, fields));
                                        }
                                    }
                                }
                                let res = self.call_fn(&fn_key, &mut cargs)?;
                                if self.fns.get(&fn_key).is_some_and(|fd| {
                                    fd.params.first().is_some_and(|p| p.mode == ParamMode::Mut)
                                }) {
                                    env.insert(receiver.to_string(), cargs[0].clone());
                                }
                                for (idx, root, fields) in mut_targets {
                                    write_back_mut_target(env, &root, &fields, cargs[idx].clone());
                                }
                                return Ok(res);
                            }
                        }
                    }
                }
                let static_key = format!("{}__{}", receiver, method);
                if self
                    .fns
                    .get(&static_key)
                    .is_some_and(|fd| fd.params.first().is_none_or(|p| p.name != "self"))
                {
                    let mut mut_targets: Vec<(usize, String, Vec<String>)> = Vec::new();
                    for (idx, a) in args.iter().enumerate() {
                        if a.mode == ParamMode::Mut {
                            if let Some((root, fields)) = extract_mut_target(&a.expr) {
                                mut_targets.push((idx, root, fields));
                            }
                        }
                    }
                    let res = self.call_fn(&static_key, &mut eval_args)?;
                    for (idx, root, fields) in mut_targets {
                        write_back_mut_target(env, &root, &fields, eval_args[idx].clone());
                    }
                    return Ok(res);
                }
                // Dynamic Algebraic Effect Handler dispatch!
                let matched_arm = self.handlers.iter().rev().find_map(|(eff, arms)| {
                    if eff == receiver {
                        arms.iter().find(|a| a.op_name == method).cloned()
                    } else {
                        None
                    }
                });
                if let Some(arm) = matched_arm {
                    let mut arm_env = env.clone();
                    let (param_tys, ret_ty) = match self.types.effect_op(receiver, method) {
                        Some(op) => (
                            op.params.iter().map(|p| p.ty.clone()).collect(),
                            Some(op.ret_ty.clone()),
                        ),
                        None => (Vec::new(), None),
                    };
                    for (i, (pname, val)) in arm.params.iter().zip(eval_args).enumerate() {
                        let val = self.conform_opt(val, param_tys.get(i));
                        arm_env.insert(pname.clone(), val);
                    }
                    let v = self.eval_own_body(&arm.body, &mut arm_env, old_env, old_tables)?;
                    return Ok(self.conform_opt(v, ret_ty.as_ref()));
                }
                Err(RuntimeFault::RuntimeError(format!(
                    "unsupported method call '{}.{}'",
                    receiver, method
                )))
            }
        }
    }
}

fn values_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::F64(x), Value::F64(y)) => (x - y).abs() < 1e-9,
        _ => match (a.as_i128(), b.as_i128()) {
            (Some(x), Some(y)) => x == y,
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
