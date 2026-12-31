//! Runs one function on many inputs, for `axiom sim` and `axiom fuzz`.
//!
//! The cases have numbers. The seed of a case follows from its number and the other way round, so
//! a seed is enough to make the same case again, in the interpreter and in native code.

use crate::ast::*;
use crate::backend::jit_rt::JitError;
use crate::backend::jit_rt::VirtualHalGuard;
use crate::codegen_arm64::JitValue;
use crate::codegen_x86_64::jit_run_native;
use crate::lexer::{TokenKind, tokenize};
use crate::parser::parse_module;
use crate::runtime::inputs::{Case, Inputs, LANES, Lanes, NoInput, Row};
use crate::runtime::{Interpreter, Outcome, RuntimeFault};
use crate::verify::effects::{collect_block_calls, collect_expr_calls};
use std::collections::BTreeSet;

const FIRST_SEED: u64 = 0xA10_0000_0001;
const SEED_STEP: u64 = 0x9E3779B97F4A7C15;
/// Undoes a multiplication by `SEED_STEP`.
const SEED_STEP_INVERSE: u64 = 0xf1de83e19937733d;
const _: () = assert!(SEED_STEP.wrapping_mul(SEED_STEP_INVERSE) == 1);
/// How often a failing case may run again to become simpler.
const SHRINK_RUNS: usize = 2_000;

pub(crate) fn seed_of(case: u64) -> u64 {
    FIRST_SEED.wrapping_add(case.wrapping_mul(SEED_STEP))
}

fn case_of(seed: u64) -> u64 {
    seed.wrapping_sub(FIRST_SEED)
        .wrapping_mul(SEED_STEP_INVERSE)
}

/// What one case says about the function.
pub(crate) enum Verdict {
    /// The function kept its contract, or ended in a way that its signature allows.
    Holds,
    /// The function does not take these arguments.
    Rejected,
    Failed(String),
    /// It says nothing, for this reason.
    Inconclusive(String),
}

/// A native loop over many cases.
pub(crate) enum NativeRun {
    /// All of them hold. This many were not rejected.
    Holds(u64),
    Failed(NativeFailure),
    /// No native code ran.
    Declined,
}

pub(crate) struct NativeFailure {
    /// The number of the failing case in the loop.
    pub index: u64,
    /// The number of cases before it that were not rejected.
    pub ran_before: u64,
    pub fault: String,
    pub case: Case,
}

pub(crate) struct Subject<'m> {
    m: &'m Module,
    pub f: &'m FnDef,
    pub inputs: Inputs,
    vm: Interpreter<'m>,
    /// The steps that each run may take.
    steps: usize,
    params: Vec<TypeExpr>,
}

impl<'m> Subject<'m> {
    pub(crate) fn new(m: &'m Module, f: &'m FnDef) -> Self {
        Subject::in_vm(Interpreter::new(m, 0), m, f)
    }

    /// `vm` runs `m`. Functions of one module can take turns with it.
    pub(crate) fn in_vm(vm: Interpreter<'m>, m: &'m Module, f: &'m FnDef) -> Self {
        Subject {
            m,
            f,
            inputs: Inputs::of(m, f),
            params: vm.param_types(&f.name),
            steps: vm.world.max_steps,
            vm,
        }
    }

    pub(crate) fn into_vm(self) -> Interpreter<'m> {
        self.vm
    }

    pub(crate) fn with_steps(mut self, steps: usize) -> Self {
        // The predicates of the refined types run before the first run.
        self.vm.world.max_steps = steps;
        Subject { steps, ..self }
    }

    /// The steps of the last run, and of the predicates that inputs had to meet since this was
    /// asked before.
    pub(crate) fn take_steps(&mut self) -> usize {
        std::mem::take(&mut self.vm.world.steps) + std::mem::take(&mut self.vm.steps_of_checks)
    }

    pub(crate) fn case(&mut self, seed: u64) -> Result<Case, NoInput> {
        self.inputs.case(&mut self.vm, seed, case_of(seed))
    }

    /// Whether the arguments meet the predicates of their refined types.
    pub(crate) fn accepts(&mut self, case: &Case) -> bool {
        self.inputs.accept(&mut self.vm, case)
    }

    pub(crate) fn outcome(&mut self, case: &Case, seed: u64) -> Outcome {
        self.vm.restart(seed);
        self.vm.world.max_steps = self.steps;
        for (table, rows) in &case.tables {
            self.vm.place_rows(table, rows);
        }
        let args = case.args.iter().zip(&self.params);
        let mut args: Vec<_> = args.map(|(arg, ty)| self.vm.place(arg, ty)).collect();
        self.vm.run_entry(&self.f.name, &mut args)
    }

    pub(crate) fn run(&mut self, case: &Case, seed: u64) -> Verdict {
        match self.outcome(case, seed) {
            Outcome::Value(_)
            | Outcome::Exit(_)
            | Outcome::Fault(RuntimeFault::DeclaredFail(..)) => Verdict::Holds,
            Outcome::Rejected(_) => Verdict::Rejected,
            Outcome::Fault(fault) => Verdict::Failed(fault.display()),
            Outcome::Inconclusive(RuntimeFault::StepLimitExceeded) => {
                Verdict::Inconclusive("the step budget of the interpreter ran out".into())
            }
            Outcome::Inconclusive(fault) => Verdict::Inconclusive(fault.display()),
        }
    }

    /// The fault of `case`, if it is `fault`. The index and the length in its text can differ.
    fn fails_with(&mut self, case: &Case, seed: u64, fault: &str) -> Option<String> {
        let words = |text: &str| text.replace(|c: char| c.is_ascii_digit(), "");
        match self.run(case, seed) {
            Verdict::Failed(found) if words(&found) == words(fault) => Some(found),
            _ => None,
        }
    }

    /// The simplest case that was found with the same fault, and what the fault says there.
    pub(crate) fn shrink(&mut self, case: &Case, seed: u64, fault: String) -> (Case, String) {
        let mut best = (case.clone(), fault);
        let mut runs = 0;
        // A fault that only native code has cannot be tried on other cases.
        if self.fails_with(case, seed, &best.1).is_none() {
            return best;
        }
        loop {
            let simpler = best.0.smaller().find_map(|case| {
                runs += 1;
                if runs > SHRINK_RUNS || !self.accepts(&case) {
                    return None;
                }
                let fault = self.fails_with(&case, seed, &best.1)?;
                Some((case, fault))
            });
            match simpler {
                Some(simpler) => best = simpler,
                None => return best,
            }
        }
    }

    /// Whether the native loop can make the arguments and check the contract.
    pub(crate) fn has_native_form(&self) -> bool {
        let f = self.f;
        let scalar = |ty: &TypeExpr| matches!(ty, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool);
        f.name != "main"
            && f.type_params.is_empty()
            && f.fails.is_empty()
            && f.tier != Tier::Gpu
            && scalar(&f.ret_ty)
            && (f.params.iter()).all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
            // The cases of a native loop share one world, the ones of the interpreter do not.
            && f.uses.is_empty()
            && !(self.m.items.iter()).any(|it| matches!(it, Item::Table(_) | Item::ExternFn(_)))
            && !f.ensures.iter().any(has_old)
    }

    /// Runs `count` cases in native code, from the one with the seed `first` on.
    pub(crate) fn run_native(&mut self, first: u64, count: u64) -> NativeRun {
        if count == 0 || !self.has_native_form() {
            return NativeRun::Declined;
        }
        let Some(first_failure) = self.native_loop(first, count) else {
            return NativeRun::Declined;
        };
        let (index, ran_before, fault) = match first_failure {
            Loop::Holds(ran) => return NativeRun::Holds(ran),
            Loop::Broken {
                index,
                ran_before,
                clause,
            } => {
                let clause = crate::fmt::format_expr(&self.f.ensures[clause]);
                let fault = RuntimeFault::EnsuresViolated(clause);
                (index, ran_before, fault.display())
            }
            Loop::Fault(fault) => {
                let Some((index, ran_before)) = self.find_fault(first, count) else {
                    return NativeRun::Declined;
                };
                (index, ran_before, fault)
            }
        };
        let seed = seed_after(first, index);
        let Ok(case) = self.case(seed) else {
            return NativeRun::Declined;
        };
        // The interpreter says more about the same fault than native code does.
        let fault = match self.run(&case, seed) {
            Verdict::Failed(fault) => fault,
            // The fault is in `requires`, so the function does not take these arguments.
            Verdict::Rejected => return NativeRun::Declined,
            Verdict::Holds | Verdict::Inconclusive(_) => fault,
        };
        NativeRun::Failed(NativeFailure {
            index,
            ran_before,
            fault,
            case,
        })
    }

    /// A fault ends the loop without the number of its case. The loop does the same each time, so
    /// the shortest one that still ends with the fault has the case at its end.
    fn find_fault(&self, first: u64, count: u64) -> Option<(u64, u64)> {
        let (mut holds, mut faults, mut ran) = (0, count, 0);
        while faults - holds > 1 {
            let middle = holds + (faults - holds) / 2;
            match self.native_loop(first, middle)? {
                Loop::Holds(n) => (holds, ran) = (middle, n),
                Loop::Fault(_) => faults = middle,
                Loop::Broken { .. } => return None,
            }
        }
        Some((holds, ran))
    }

    fn native_loop(&self, first: u64, count: u64) -> Option<Loop> {
        let clauses = self.f.ensures.len().max(1) as u64;
        if count.checked_mul(count)?.checked_mul(clauses)? > BROKEN {
            return None;
        }
        let module = loop_module(self.m, self.f, &self.inputs, first, count)?;
        let _hal = VirtualHalGuard::enter(first);
        let word = match jit_run_native(&module) {
            Ok(run) => match run.value {
                JitValue::U64(word) => word,
                _ => return None,
            },
            Err(JitError::Fault(fault)) => return Some(Loop::Fault(fault)),
            Err(JitError::Unsupported(_) | JitError::Exit(_)) => return None,
        };
        if word & BROKEN == 0 {
            return Some(Loop::Holds(word));
        }
        let word = word & !BROKEN;
        Some(Loop::Broken {
            clause: (word % clauses) as usize,
            ran_before: word / clauses % count,
            index: word / clauses / count,
        })
    }
}

pub(crate) fn seed_after(first: u64, cases: u64) -> u64 {
    first.wrapping_add(cases.wrapping_mul(SEED_STEP))
}

fn has_old(clause: &Expr) -> bool {
    tokenize(&crate::fmt::format_expr(clause))
        .is_ok_and(|tokens| tokens.iter().any(|t| t.kind == TokenKind::Old))
}

/// How a native loop ended.
enum Loop {
    Holds(u64),
    Broken {
        index: u64,
        ran_before: u64,
        clause: usize,
    },
    Fault(String),
}

/// The loop returns one word. This bit says that a clause of `ensures` is false.
const BROKEN: u64 = 1 << 63;

/// `m` with a `main` that makes the same cases as `Inputs::case` and checks the contract of `f`.
fn loop_module(m: &Module, f: &FnDef, inputs: &Inputs, first: u64, count: u64) -> Option<Module> {
    let mut module = crate::stdlib::with_referenced_stdlib(m).into_owned();
    module
        .items
        .retain(|it| !matches!(it, Item::Fn(f) if f.name == "main"));
    let names: BTreeSet<String> = (module.items.iter())
        .filter_map(|it| match it {
            Item::Fn(f) => Some(f),
            _ => None,
        })
        .flat_map(|f| std::iter::once(&f.name).chain(f.params.iter().map(|p| &p.name)))
        .cloned()
        .collect();
    let taken = |name: &str| names.contains(name);
    let own_name = |name: &str| {
        let mut name = format!("sweep_{name}");
        while taken(&name) {
            name.push('_');
        }
        name
    };
    let (accepts, clause) = (own_name("accepts"), own_name("clause"));

    // The contract gets functions of its own, so its names cannot meet the ones of the loop.
    let function = |name: &str, params, ret_ty, body| FnDef {
        tier: Tier::Shared,
        reactive: false,
        memo: false,
        fast_math: false,
        is_drop_glue: false,
        name: name.into(),
        type_params: Vec::new(),
        type_bounds: Vec::new(),
        params,
        ret_ty,
        uses: f.uses.clone(),
        fails: Vec::new(),
        requires: Vec::new(),
        ensures: Vec::new(),
        ensures_bind: None,
        decreases: None,
        is_priv: false,
        origin_module: f.origin_module.clone(),
        body,
        span: f.span,
    };
    let block = |stmts, tail| Block {
        stmts,
        tail: Some(Box::new(tail)),
        span: f.span,
    };
    let statements = |stmts| Block {
        stmts,
        tail: None,
        span: f.span,
    };
    let return_unless = |cond: &Expr, value| Stmt::If {
        cond: cond.clone(),
        then_blk: statements(Vec::new()),
        else_blk: Some(statements(vec![Stmt::Return {
            value: Some(value),
            span: f.span,
        }])),
        span: f.span,
    };
    let no = Expr::BoolLit(false, f.span);
    let requires = f.requires.iter().map(|r| return_unless(r, no.clone()));
    let body = block(requires.collect(), Expr::BoolLit(true, f.span));
    let accepts_fn = function(&accepts, f.params.clone(), TypeExpr::Bool, body);

    let result = f.ensures_bind.clone();
    let result = result.unwrap_or_else(|| own_name("result"));
    let mut params = f.params.clone();
    for param in &mut params {
        if param.name == result {
            param.name = own_name("hidden");
        }
    }
    params.push(Param {
        name: result,
        ty: f.ret_ty.clone(),
        mode: ParamMode::Read,
        span: f.span,
    });
    let number = |n: usize| Expr::IntLit(n as i128, f.span);
    let ensures = f.ensures.iter().enumerate();
    let ensures = ensures.map(|(nth, clause)| return_unless(clause, number(nth + 1)));
    let body = block(ensures.collect(), number(0));
    let clause_fn = function(&clause, params, TypeExpr::U64, body);

    // `accepts` and `clause` check the contract of the call that the loop makes, and the functions
    // check the ones of all other calls.
    let called = calls_from(&module, &f.name);
    let mut body_of_f = f.name.clone();
    let mut checked = Vec::new();
    for item in &mut module.items {
        match item {
            Item::Fn(g) if called.contains(&g.name) && has_contract(g) => {
                let body = own_name(&format!("body_{}", g.name));
                if g.name == f.name {
                    body_of_f = body.clone();
                }
                checked.push(Item::Fn(split_contract(g, body, own_name("result"))?));
            }
            Item::Impl(methods) if methods.methods.iter().any(has_contract) => return None,
            _ => {}
        }
    }
    module.items.extend(checked);

    let source = loop_source(f, &body_of_f, inputs, first, count, &accepts, &clause);
    let loop_items = parse_module(&source).ok()?.items;
    module.items.extend(loop_items);
    module.items.push(Item::Fn(accepts_fn));
    module.items.push(Item::Fn(clause_fn));
    Some(module)
}

fn has_contract(f: &FnDef) -> bool {
    !f.requires.is_empty() || !f.ensures.is_empty()
}

/// `name` and the functions that it calls, directly or through others.
fn calls_from(m: &Module, name: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::from([name.to_string()]);
    let mut open = vec![name.to_string()];
    while let Some(name) = open.pop() {
        let mut calls = BTreeSet::new();
        for item in &m.items {
            match item {
                Item::Fn(f) if f.name == name => {
                    collect_block_calls(&f.body, &mut calls);
                    for clause in f.requires.iter().chain(&f.ensures) {
                        collect_expr_calls(clause, &mut calls);
                    }
                }
                // Which method a call means is not known here.
                Item::Impl(methods) => {
                    for method in &methods.methods {
                        collect_block_calls(&method.body, &mut calls);
                    }
                }
                _ => {}
            }
        }
        for call in calls {
            let Some(name) = call.strip_prefix("fn:") else {
                continue;
            };
            if found.insert(name.into()) {
                open.push(name.into());
            }
        }
    }
    found
}

/// Moves the body of `f` into the function `body`, which this returns. What stays asserts the
/// contract around a call of it. `None` if a program cannot write that.
fn split_contract(f: &mut FnDef, body: String, result: String) -> Option<FnDef> {
    let takes = f.params.iter().any(|p| p.mode == ParamMode::Take);
    if !f.type_params.is_empty()
        || !f.fails.is_empty()
        || f.ensures.iter().any(has_old)
        || (takes && !f.ensures.is_empty())
    {
        return None;
    }
    let span = f.span;
    let call = |callee: &str, args| Expr::Call {
        callee: callee.into(),
        args,
        span,
    };
    let assert = |clause: Expr| Stmt::ExprStmt {
        expr: call("assert", vec![CallArg::read(clause)]),
        span,
    };
    let args = f.params.iter().map(|p| CallArg {
        mode: p.mode,
        expr: Expr::Var(p.name.clone(), span),
        span,
    });
    let value = call(&body, args.collect());
    let mut stmts: Vec<Stmt> = f.requires.drain(..).map(assert).collect();
    let tail = if f.ensures.is_empty() {
        value
    } else {
        let name = f.ensures_bind.take().unwrap_or(result);
        if f.params.iter().any(|p| p.name == name) {
            return None;
        }
        stmts.push(Stmt::Let {
            mutable: false,
            name: name.clone(),
            ty: Some(f.ret_ty.clone()),
            value,
            span,
        });
        stmts.extend(f.ensures.drain(..).map(assert));
        Expr::Var(name, span)
    };
    let mut inner = f.clone();
    inner.name = body;
    f.body = Block {
        stmts,
        tail: Some(Box::new(tail)),
        span,
    };
    Some(inner)
}

fn loop_source(
    f: &FnDef,
    body: &str,
    inputs: &Inputs,
    first: u64,
    count: u64,
    accepts: &str,
    clause: &str,
) -> String {
    let mut rows: Vec<Row> = Vec::new();
    let (mut starts, mut lens) = (Vec::new(), Vec::new());
    let mut add = |lanes: &Lanes| {
        for lane in lanes {
            starts.push(rows.len());
            lens.push(lane.len());
            rows.extend(lane);
        }
    };
    add(&inputs.unsigned);
    add(&inputs.signed);

    let mut draws = String::new();
    let mut args = Vec::new();
    let mut numbers = 0;
    for (nth, param) in f.params.iter().enumerate() {
        draws.push_str(&format!(
            "        state = state ^ (state >> 12);
        state = state ^ (state << 25);
        state = state ^ (state >> 27);
        let word_{nth}: u64 = state *% 2685821657736338717;\n"
        ));
        args.push(format!("arg_{nth}"));
        if param.ty == TypeExpr::Bool {
            draws.push_str(&format!(
                "        let arg_{nth}: bool = word_{nth} % 2 == 0;\n"
            ));
            continue;
        }
        let signed = param.ty == TypeExpr::I64;
        let kinds = if signed { LANES } else { 0 };
        let arg = if signed {
            format!("I64.from_bits(bits_{nth})")
        } else {
            format!("bits_{nth}")
        };
        draws.push_str(&format!(
            "        let lane_{nth}: u64 = {kinds} + (case +% {numbers} *% (case / {LANES})) % {LANES};
        let rows_{nth}: u64 = lens.get(lane_{nth});
        let row_{nth}: u64 = starts.get(lane_{nth}) + word_{nth} % rows_{nth};
        let span_{nth}: u64 = spans.get(row_{nth});
        let mut bits_{nth}: u64 = word_{nth};
        if span_{nth} != 0 {{ bits_{nth} = los.get(row_{nth}) +% ((word_{nth} / rows_{nth}) % span_{nth}); }}
        let arg_{nth}: {} = {arg};\n",
            param.ty.display()
        ));
        numbers += 1;
    }
    let los = rows.iter().map(|row| row.lo.to_string());
    let (los, spans) = (los.collect(), rows.iter().map(|row| row.span.to_string()));
    let list = |name: &str, items: Vec<String>| {
        format!("    let {name}: Vec<u64> = [{}];\n", items.join(", "))
    };
    let text = |items: Vec<usize>| items.iter().map(usize::to_string).collect();
    let lists = [
        list("los", los),
        list("spans", spans.collect()),
        list("starts", text(starts)),
        list("lens", text(lens)),
    ]
    .concat();
    let uses = if f.uses.is_empty() {
        String::new()
    } else {
        format!(" uses {{ {} }}", f.uses.join(", "))
    };
    let args = args.join(", ");
    let result_args = if args.is_empty() {
        "result".into()
    } else {
        format!("{args}, result")
    };
    let clauses = f.ensures.len().max(1);
    let ret = f.ret_ty.display();
    format!(
        "module sweep
fn main() -> u64{uses} {{
{lists}    let mut index: u64 = 0;
    let mut ran: u64 = 0;
    while index < {count} {{
        let seed: u64 = {first} +% index *% {SEED_STEP};
        let case: u64 = (seed -% {FIRST_SEED}) *% {SEED_STEP_INVERSE};
        let mut state: u64 = seed;
        if seed == 0 {{ state = {SEED_STEP}; }}
{draws}        if {accepts}({args}) {{
            let result: {ret} = {body}({args});
            let broken: u64 = {clause}({result_args});
            if broken != 0 {{
                return {BROKEN} | ((index * {count} + ran) * {clauses} + broken - 1);
            }}
            ran += 1;
        }}
        index += 1;
    }}
    ran
}}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body returns its inputs mixed to one number, so a run that sums them up sees any
    /// difference between the numbers of the two generators.
    #[test]
    fn native_code_and_the_interpreter_make_the_same_cases() {
        let source = "module same
fn mix(a: u64, b: i64, c: bool, d: u64) -> bool
    requires { a != 3, b > -7000 || c }
    ensures |r| { a *% 31 +% d < 18000000000000000000 }
{ c }";
        let m = parse_module(source).unwrap();
        let Item::Fn(f) = &m.items[0] else { panic!() };
        let mut subject = Subject::new(&m, f);
        let first = seed_of(0);
        let mut expected = Vec::new();
        let mut ran = 0;
        for index in 0..4000 {
            let case = subject.case(seed_after(first, index)).ok().unwrap();
            match subject.run(&case, 1) {
                Verdict::Holds => ran += 1,
                Verdict::Rejected => {}
                Verdict::Failed(_) => {
                    expected.push((index, ran, case.args));
                    ran = 0;
                }
                Verdict::Inconclusive(reason) => panic!("{reason}"),
            }
        }
        assert!(expected.len() > 20, "{}", expected.len());
        let mut at = 0;
        for (index, ran, args) in expected {
            match subject.run_native(seed_after(first, at), 4000) {
                NativeRun::Failed(failure) => {
                    assert_eq!((at + failure.index, failure.ran_before), (index, ran));
                    assert_eq!(failure.case.args, args);
                }
                NativeRun::Holds(_) => panic!("case {index} fails only in the interpreter"),
                NativeRun::Declined => return,
            }
            at = index + 1;
        }
    }
}
