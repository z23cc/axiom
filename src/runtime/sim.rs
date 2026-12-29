use crate::ast::*;
use crate::backend::jit_rt::VirtualHalGuard;
use crate::codegen_arm64::JitValue;
use crate::codegen_x86_64::jit_run_native;
use crate::runtime::{Interpreter, RuntimeFault, Value, VirtualWorld};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct SimFailure {
    pub replay_seed: String,
    pub fault: String,
    pub original_inputs: BTreeMap<String, String>,
    pub shrunk_inputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct FnSimReport {
    pub fn_name: String,
    pub status: String, // "SIM_VERIFIED" | "SIM_FAILED" | "SKIPPED"
    pub seeds_tested: usize,
    pub valid_cases_run: usize,
    pub failure: Option<SimFailure>,
}

pub fn simulate_module(m: &Module, seeds: usize, fixed_seed: Option<u64>) -> Vec<FnSimReport> {
    simulate_module_with_mode(m, seeds, fixed_seed, false)
}

const FIRST_SEED: u64 = 0xA10_0000_0001;
const SEED_STEP: u64 = 0x9E3779B97F4A7C15;
const JIT_PREFIX: usize = 16;

// The original sweep is a permutation of u64. Undo its odd stride to recover
// the generator bucket from existing sim:// URIs without searching the sweep.
fn replay_bucket(seed: u64) -> usize {
    const INVERSE: u64 = 0xf1de83e19937733d;
    const _: () = assert!(SEED_STEP.wrapping_mul(INVERSE) == 1);
    (seed.wrapping_sub(FIRST_SEED).wrapping_mul(INVERSE) % 6) as usize
}

pub(crate) fn parse_sim_seed(value: &str) -> Result<u64, String> {
    let raw = value.strip_prefix("sim://").unwrap_or(value);
    u64::from_str_radix(raw.strip_prefix("0x").unwrap_or(raw), 16)
        .map_err(|_| format!("invalid simulation seed: {value}"))
}

/// Accept ordinary seeds and native batch replay URIs from the CLI or MCP.
pub fn simulate_with_replay(
    m: &Module,
    seeds: usize,
    replay: Option<&str>,
    use_jit: bool,
) -> Result<Vec<FnSimReport>, String> {
    if let Some((seed, suffix)) = replay.and_then(|s| s.split_once("/jit/")) {
        let base = parse_sim_seed(seed)?;
        let (count, name) = suffix.split_once('/').ok_or("missing JIT replay target")?;
        let iters = count
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("invalid JIT replay length")?;
        let f = m
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == name && is_jit_sim_eligible(m, f) => Some(f),
                _ => None,
            })
            .ok_or("missing or unsupported JIT replay target")?;
        // Never silently replace a native replay with a fresh interpreter input.
        let report = jit_report(m, f, base, iters, 0, 0)
            .ok_or("native JIT replay unavailable for this program or platform")?;
        return Ok(vec![report]);
    }
    Ok(simulate_module_with_mode(
        m,
        seeds,
        replay.map(parse_sim_seed).transpose()?,
        use_jit,
    ))
}

/// Run deterministic simulation testing across `m`; when `use_jit` is true, eligible functions
/// execute bulk seed sweeps natively in-process under `VirtualHalGuard` and fall back to the
/// interpreter for edge-case probing, shrinking, or unsupported constructs.
pub fn simulate_module_with_mode(
    m: &Module,
    seeds: usize,
    fixed_seed: Option<u64>,
    use_jit: bool,
) -> Vec<FnSimReport> {
    let mut structs = BTreeMap::new();
    let mut typestates = BTreeMap::new();
    let mut tables = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Struct(s) => {
                structs.insert(s.name.clone(), s.clone());
            }
            Item::Typestate(ts) => {
                typestates.insert(ts.name.clone(), ts.clone());
            }
            Item::Table(t) => {
                tables.insert(t.name.clone(), t.clone());
            }
            Item::Fn(_)
            | Item::ExternFn(_)
            | Item::Effect(_)
            | Item::Test(_)
            | Item::TypeAlias(_)
            | Item::Trait(_)
            | Item::Impl(_) => {}
        }
    }

    let mut reports = Vec::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.requires.is_empty() && f.ensures.is_empty() {
                continue;
            }
            reports.push(simulate_fn(
                m,
                f,
                &structs,
                &typestates,
                &tables,
                seeds,
                fixed_seed,
                use_jit,
            ));
        }
    }
    reports
}

#[allow(clippy::too_many_arguments)]
fn simulate_fn(
    m: &Module,
    f: &FnDef,
    structs: &BTreeMap<String, StructDef>,
    typestates: &BTreeMap<String, TypestateDef>,
    tables: &BTreeMap<String, TableDef>,
    seeds: usize,
    fixed_seed: Option<u64>,
    use_jit: bool,
) -> FnSimReport {
    let count = if fixed_seed.is_some() { 1 } else { seeds };
    let mut valid_runs = 0;
    for idx in 0..count {
        let seed = fixed_seed
            .unwrap_or_else(|| FIRST_SEED.wrapping_add((idx as u64).wrapping_mul(SEED_STEP)));
        if idx == JIT_PREFIX && use_jit && is_jit_sim_eligible(m, f) {
            if let Some(report) = jit_report(m, f, seed, count - idx, idx, valid_runs) {
                return report;
            }
            // The native compiler declined. Continue with the same sequence.
        }

        let bucket = replay_bucket(seed);
        let mut gen_world = VirtualWorld::new(seed);
        let mut interp = Interpreter::new(m, seed);
        for (tname, tdef) in tables {
            let mut rows = Vec::with_capacity(4);
            for _ in 0..4 {
                let mut row = BTreeMap::new();
                for col in &tdef.fields {
                    row.insert(
                        col.name.clone(),
                        gen_val(&col.ty, bucket, &mut gen_world, structs, typestates),
                    );
                }
                rows.push(row);
            }
            interp.world.tables.insert(tname.clone(), rows);
        }

        let orig_args: Vec<Value> = f
            .params
            .iter()
            .map(|p| gen_val(&p.ty, bucket, &mut gen_world, structs, typestates))
            .collect();
        let init_tables = interp.world.tables.clone();
        match interp.call_fn(&f.name, &mut orig_args.clone()) {
            Ok(_) | Err(RuntimeFault::DeclaredFail(_, _)) => valid_runs += 1,
            Err(RuntimeFault::RequiresViolated(_)) => {}
            Err(fault) => {
                let fault = fault.display();
                let shrunk = shrink_inputs(m, f, seed, &orig_args, &init_tables, &fault);
                return FnSimReport {
                    fn_name: f.name.clone(),
                    status: "SIM_FAILED".into(),
                    seeds_tested: idx + 1,
                    valid_cases_run: valid_runs + 1,
                    failure: Some(SimFailure {
                        replay_seed: format!("sim://0x{seed:016x}"),
                        fault,
                        original_inputs: format_args(&f.params, &orig_args),
                        shrunk_inputs: format_args(&f.params, &shrunk),
                    }),
                };
            }
        }
    }
    success_report(f, count, valid_runs)
}

fn success_report(f: &FnDef, count: usize, valid_runs: usize) -> FnSimReport {
    FnSimReport {
        fn_name: f.name.clone(),
        status: if valid_runs > 0 {
            "SIM_VERIFIED"
        } else {
            "SKIPPED"
        }
        .into(),
        seeds_tested: count,
        valid_cases_run: valid_runs,
        failure: None,
    }
}

fn jit_report(
    m: &Module,
    f: &FnDef,
    base: u64,
    iters: usize,
    prefix: usize,
    valid: usize,
) -> Option<FnSimReport> {
    let failed = match try_simulate_fn_jit(m, f, base, iters)? {
        Ok(n) => return Some(success_report(f, prefix + iters, valid + n)),
        Err(failed) => failed,
    };
    let count = failed.iteration + 1;
    let fault =
        RuntimeFault::EnsuresViolated(crate::fmt::format_expr(&f.ensures[failed.clause])).display();
    let tables = BTreeMap::new();
    // A fresh interpreter cannot reproduce the HAL state of earlier iterations.
    // Only shrink pure cases whose native failure it also observes.
    let shrunk =
        if f.uses.is_empty() && same_failure(m, &f.name, base, &failed.args, &tables, &fault) {
            shrink_inputs(m, f, base, &failed.args, &tables, &fault)
        } else {
            failed.args.clone()
        };
    Some(FnSimReport {
        fn_name: f.name.clone(),
        status: "SIM_FAILED".into(),
        seeds_tested: prefix + count,
        valid_cases_run: valid + failed.valid_before + 1,
        failure: Some(SimFailure {
            replay_seed: format!("sim://0x{base:016x}/jit/{count}/{}", f.name),
            fault,
            original_inputs: format_args(&f.params, &failed.args),
            shrunk_inputs: format_args(&f.params, &shrunk),
        }),
    })
}

fn is_jit_sim_eligible(m: &Module, f: &FnDef) -> bool {
    if f.name == "main"
        || !f.type_params.is_empty()
        || !f.fails.is_empty()
        || f.tier == Tier::Gpu
        || !f
            .uses
            .iter()
            .all(|u| matches!(u.as_str(), "Clock" | "Rand" | "Fs"))
    {
        return false;
    }
    let scalar = |t: &TypeExpr| matches!(t, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool);
    if !scalar(&f.ret_ty)
        || !f
            .params
            .iter()
            .all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
    {
        return false;
    }
    if m.items.iter().any(|it| matches!(it, Item::Table(_))) {
        return false;
    }
    // Reject `old(...)` in ensures (requires pre-state snapshot)
    !f.ensures.iter().any(expr_has_old)
}

fn expr_has_old(e: &Expr) -> bool {
    match e {
        Expr::Old(_, _) => true,
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => expr_has_old(expr),
        Expr::Binary { lhs, rhs, .. } => expr_has_old(lhs) || expr_has_old(rhs),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().any(|a| expr_has_old(&a.expr))
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            expr_has_old(receiver) || args.iter().any(|a| expr_has_old(&a.expr))
        }
        _ => false,
    }
}

fn subst_ident(e: &Expr, from: &str, target: &str) -> Expr {
    match e {
        Expr::Var(n, sp) if n == from => Expr::Var(target.to_string(), *sp),
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_ident(expr, from, target)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_ident(lhs, from, target)),
            rhs: Box::new(subst_ident(rhs, from, target)),
            span: *span,
        },
        Expr::Call { callee, args, span } => Expr::Call {
            callee: callee.clone(),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: subst_ident(&a.expr, from, target),
                    span: a.span,
                })
                .collect(),
            span: *span,
        },
        other => other.clone(),
    }
}

struct NativeFailure {
    iteration: usize,
    valid_before: usize,
    clause: usize,
    args: Vec<Value>,
}

fn binary(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span: Span::default(),
    }
}

// Keep the input stream separate from Rand calls in the function under test.
// Emit the same xorshift64* recurrence as VirtualWorld::next_u64.
fn next_input(stmts: &mut Vec<Stmt>) -> Expr {
    let span = Span::default();
    let state = || Expr::Var("$sim_rng".into(), span);
    for (op, n) in [(BinOp::Shr, 12), (BinOp::Shl, 25), (BinOp::Shr, 27)] {
        let shift = binary(op, state(), Expr::IntLit(n, span));
        stmts.push(Stmt::Assign {
            target: LValue::Var("$sim_rng".into(), span),
            op: AssignOp::Assign,
            value: binary(BinOp::BitXor, state(), shift),
            span,
        });
    }
    binary(
        BinOp::WrapMul,
        state(),
        Expr::IntLit(0x2545F4914F6CDD1D, span),
    )
}

/// Return the valid count, a specific failed contract, or None if JIT declined.
fn try_simulate_fn_jit(
    m: &Module,
    f: &FnDef,
    base_seed: u64,
    iters: usize,
) -> Option<Result<usize, NativeFailure>> {
    // The JIT returns one word. Reserve its top bit for failure, and encode
    // the iteration, number of valid preceding cases and clause in mixed radix.
    const FAILURE: u64 = 1 << 63;
    let clauses = f.ensures.len().max(1);
    if iters.checked_mul(iters)?.checked_mul(clauses)? as u64 > FAILURE {
        return None;
    }
    let sp = Span::default();
    let mut body_stmts: Vec<Stmt> = Vec::new();
    body_stmts.push(Stmt::Let {
        mutable: true,
        name: "$sim_i".into(),
        ty: Some(TypeExpr::U64),
        value: Expr::IntLit(0, sp),
        span: sp,
    });
    body_stmts.push(Stmt::Let {
        mutable: true,
        name: "$sim_valid".into(),
        ty: Some(TypeExpr::U64),
        value: Expr::IntLit(0, sp),
        span: sp,
    });

    body_stmts.push(Stmt::Let {
        mutable: true,
        name: "$sim_rng".into(),
        ty: Some(TypeExpr::U64),
        value: Expr::IntLit(
            if base_seed == 0 { SEED_STEP } else { base_seed } as i128,
            sp,
        ),
        span: sp,
    });
    let mut loop_stmts: Vec<Stmt> = Vec::new();
    let mut call_args: Vec<CallArg> = Vec::new();
    for p in &f.params {
        let rand_call = next_input(&mut loop_stmts);
        let gen_expr = match p.ty {
            TypeExpr::U64 => Expr::Binary {
                op: BinOp::Mod,
                lhs: Box::new(rand_call),
                rhs: Box::new(Expr::IntLit(1000, sp)),
                span: sp,
            },
            // Rand produces a u64. Materialize the two's-complement bits of
            // -100..=99 without triggering checked unsigned underflow.
            TypeExpr::I64 => Expr::Binary {
                op: BinOp::WrapSub,
                lhs: Box::new(Expr::Binary {
                    op: BinOp::Mod,
                    lhs: Box::new(rand_call),
                    rhs: Box::new(Expr::IntLit(200, sp)),
                    span: sp,
                }),
                rhs: Box::new(Expr::IntLit(100, sp)),
                span: sp,
            },
            TypeExpr::Bool => Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(Expr::Binary {
                    op: BinOp::Mod,
                    lhs: Box::new(rand_call),
                    rhs: Box::new(Expr::IntLit(2, sp)),
                    span: sp,
                }),
                rhs: Box::new(Expr::IntLit(0, sp)),
                span: sp,
            },
            _ => return None,
        };
        loop_stmts.push(Stmt::Let {
            mutable: false,
            name: p.name.clone(),
            ty: Some(p.ty.clone()),
            value: gen_expr,
            span: sp,
        });
        call_args.push(CallArg {
            mode: ParamMode::Read,
            expr: Expr::Var(p.name.clone(), sp),
            span: sp,
        });
    }

    let mut check_stmts: Vec<Stmt> = Vec::new();
    check_stmts.push(Stmt::Let {
        mutable: false,
        name: "$sim_res".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::Call {
            callee: f.name.clone(),
            args: call_args,
            span: sp,
        },
        span: sp,
    });
    let ens_bind = f.ensures_bind.as_deref().unwrap_or("ret");
    for (clause, ens) in f.ensures.iter().enumerate() {
        let packed = binary(
            BinOp::Add,
            binary(
                BinOp::Mul,
                Expr::Var("$sim_i".into(), sp),
                Expr::IntLit(iters as i128, sp),
            ),
            Expr::Var("$sim_valid".into(), sp),
        );
        let packed = binary(
            BinOp::Add,
            binary(BinOp::Mul, packed, Expr::IntLit(clauses as i128, sp)),
            Expr::IntLit(clause as i128, sp),
        );
        let cond = subst_ident(ens, ens_bind, "$sim_res");
        check_stmts.push(Stmt::If {
            cond: Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(cond),
                span: sp,
            },
            then_blk: Block {
                stmts: vec![Stmt::Return {
                    value: Some(binary(
                        BinOp::BitOr,
                        Expr::IntLit(FAILURE as i128, sp),
                        packed,
                    )),
                    span: sp,
                }],
                tail: None,
                span: sp,
            },
            else_blk: None,
            span: sp,
        });
    }
    check_stmts.push(Stmt::Assign {
        target: LValue::Var("$sim_valid".into(), sp),
        op: AssignOp::Assign,
        value: Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(Expr::Var("$sim_valid".into(), sp)),
            rhs: Box::new(Expr::IntLit(1, sp)),
            span: sp,
        },
        span: sp,
    });

    if let Some(req_cond) = f.requires.iter().cloned().reduce(|acc, r| Expr::Binary {
        op: BinOp::And,
        lhs: Box::new(acc),
        rhs: Box::new(r),
        span: sp,
    }) {
        loop_stmts.push(Stmt::If {
            cond: req_cond,
            then_blk: Block {
                stmts: check_stmts,
                tail: None,
                span: sp,
            },
            else_blk: None,
            span: sp,
        });
    } else {
        loop_stmts.extend(check_stmts);
    }

    loop_stmts.push(Stmt::Assign {
        target: LValue::Var("$sim_i".into(), sp),
        op: AssignOp::Assign,
        value: Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(Expr::Var("$sim_i".into(), sp)),
            rhs: Box::new(Expr::IntLit(1, sp)),
            span: sp,
        },
        span: sp,
    });

    body_stmts.push(Stmt::While {
        cond: Expr::Binary {
            op: BinOp::Lt,
            lhs: Box::new(Expr::Var("$sim_i".into(), sp)),
            rhs: Box::new(Expr::IntLit(iters as i128, sp)),
            span: sp,
        },
        invariants: Vec::new(),
        decreases: None,
        body: Block {
            stmts: loop_stmts,
            tail: None,
            span: sp,
        },
        span: sp,
    });

    let mut sim_mod = m.clone();
    sim_mod
        .items
        .retain(|it| !matches!(it, Item::Fn(fn_d) if fn_d.name == "main"));
    sim_mod.items.push(Item::Fn(FnDef {
        tier: Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        name: "main".into(),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        params: Vec::new(),
        ret_ty: TypeExpr::U64,
        uses: f.uses.clone(),
        fails: Vec::new(),
        requires: Vec::new(),
        ensures: Vec::new(),
        ensures_bind: None,
        decreases: None,
        is_priv: false,
        origin_module: None,
        body: Block {
            stmts: body_stmts,
            tail: Some(Box::new(Expr::Var("$sim_valid".into(), sp))),
            span: sp,
        },
        span: sp,
    }));

    let _hal = VirtualHalGuard::enter(base_seed);
    let res = jit_run_native(&sim_mod).ok()?;
    let raw = match res.value {
        JitValue::U64(v) => v,
        JitValue::I64(v) => v as u64,
        _ => return None,
    };
    if raw & FAILURE == 0 {
        return Some(Ok(raw as usize));
    }
    let packed = (raw & !FAILURE) as usize;
    let clause = packed % clauses;
    let valid_before = (packed / clauses) % iters;
    let iteration = (packed / clauses) / iters;
    if iteration >= iters || valid_before > iteration || clause >= f.ensures.len() {
        return None;
    }
    let mut w = VirtualWorld::new(base_seed);
    for _ in 0..iteration.checked_mul(f.params.len())? {
        w.next_u64();
    }
    let mut args = Vec::with_capacity(f.params.len());
    for p in &f.params {
        let r = w.next_u64();
        args.push(match p.ty {
            TypeExpr::U64 => Value::U64(r % 1000),
            TypeExpr::I64 => Value::I64((r % 200) as i64 - 100),
            TypeExpr::Bool => Value::Bool(r % 2 == 0),
            _ => return None,
        });
    }
    Some(Err(NativeFailure {
        iteration,
        valid_before,
        clause,
        args,
    }))
}

fn gen_val(
    ty: &TypeExpr,
    iter_idx: usize,
    w: &mut VirtualWorld,
    structs: &BTreeMap<String, StructDef>,
    typestates: &BTreeMap<String, TypestateDef>,
) -> Value {
    match ty {
        TypeExpr::U64 => {
            let r = w.next_u64();
            match iter_idx % 6 {
                0 => Value::U64(r % 25),
                1 => Value::U64(r % 500),
                2 => {
                    let edges = [0, 1, 2, 10, 100, u64::MAX - 1, u64::MAX];
                    Value::U64(edges[(r as usize) % edges.len()])
                }
                3 => Value::U64(r % 10_000),
                4 => Value::U64(1 + (r % 64)),
                _ => Value::U64(r % 100_000),
            }
        }
        TypeExpr::I64 => {
            let r = w.next_u64();
            let v = (r % 200) as i64 - 100;
            Value::I64(v)
        }
        TypeExpr::F64 => {
            let r = w.next_u64();
            Value::F64((r % 1000) as f64 * 0.25)
        }
        TypeExpr::Bool => Value::Bool(w.next_u64() % 2 == 0),
        TypeExpr::Str => Value::Str(format!("s{}", w.next_u64() % 100)),
        TypeExpr::Unit => Value::Unit,
        TypeExpr::Key(tbl) => Value::Key(tbl.clone(), w.next_u64() % 4),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            gen_val(inner, iter_idx, w, structs, typestates)
        }
        TypeExpr::Named(name) => {
            let mut fs = BTreeMap::new();
            if let Some(sdef) = structs.get(name) {
                for f in &sdef.fields {
                    fs.insert(
                        f.name.clone(),
                        gen_val(&f.ty, iter_idx, w, structs, typestates),
                    );
                }
            }
            Value::Struct(name.clone(), fs)
        }
        TypeExpr::Typestate(ts, v) => {
            let mut fs = BTreeMap::new();
            if let Some(tdef) = typestates.get(ts) {
                if let Some(vdef) = tdef.variants.iter().find(|x| &x.name == v) {
                    for f in &vdef.fields {
                        fs.insert(
                            f.name.clone(),
                            gen_val(&f.ty, iter_idx, w, structs, typestates),
                        );
                    }
                }
            }
            Value::Variant(ts.clone(), v.clone(), fs)
        }
        TypeExpr::Union(_) => Value::Unit,
    }
}

/// Binary/delta shrinking of failing numeric inputs toward 0 while preserving failure
fn shrink_inputs(
    m: &Module,
    f: &FnDef,
    seed: u64,
    failing_args: &[Value],
    init_tables: &BTreeMap<String, Vec<BTreeMap<String, Value>>>,
    expected: &str,
) -> Vec<Value> {
    let mut best = failing_args.to_vec();
    for _round in 0..8 {
        let mut improved = false;
        for i in 0..best.len() {
            let candidates = shrink_value_candidates(&best[i]);
            for cand in candidates {
                let mut trial = best.clone();
                trial[i] = cand;
                if same_failure(m, &f.name, seed, &trial, init_tables, expected) {
                    best = trial;
                    improved = true;
                    break;
                }
            }
        }
        if !improved {
            break;
        }
    }
    best
}

fn shrink_value_candidates(v: &Value) -> Vec<Value> {
    match v {
        Value::U64(n) if *n > 0 => {
            let mut c = vec![Value::U64(0), Value::U64(1), Value::U64(n / 2)];
            if *n > 2 {
                c.push(Value::U64(n - 1));
            }
            c.into_iter().filter(|x| x != v).collect()
        }
        Value::I64(n) if *n != 0 => vec![Value::I64(0), Value::I64(n / 2)]
            .into_iter()
            .filter(|x| x != v)
            .collect(),
        Value::Struct(name, fs) => {
            let mut out = Vec::new();
            for (k, fv) in fs {
                for sub in shrink_value_candidates(fv) {
                    let mut next = fs.clone();
                    next.insert(k.clone(), sub);
                    out.push(Value::Struct(name.clone(), next));
                }
            }
            out
        }
        Value::Variant(ts, var, fs) => {
            let mut out = Vec::new();
            for (k, fv) in fs {
                for sub in shrink_value_candidates(fv) {
                    let mut next = fs.clone();
                    next.insert(k.clone(), sub);
                    out.push(Value::Variant(ts.clone(), var.clone(), next));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn same_failure(
    m: &Module,
    fn_name: &str,
    seed: u64,
    args: &[Value],
    init_tables: &BTreeMap<String, Vec<BTreeMap<String, Value>>>,
    expected: &str,
) -> bool {
    let mut trial = args.to_vec();
    let mut interp = Interpreter::new(m, seed);
    interp.world.tables = init_tables.clone();
    matches!(
        interp.call_fn(fn_name, &mut trial),
        Err(fault) if fault.display() == expected
    )
}

fn format_args(params: &[Param], vals: &[Value]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (p, v) in params.iter().zip(vals.iter()) {
        map.insert(p.name.clone(), v.display());
    }
    map
}
