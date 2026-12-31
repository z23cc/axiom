//! Runs each function that Tier 1 proved on inputs of the fuzzer, for `axiom check`.
//!
//! A proof covers all inputs, so a run that breaks the contract of a proven function means that the
//! prover or the interpreter is wrong. Either way the function does not count as proven any more.
//! The runs stay in the interpreter with its virtual world: they have a step budget, they run no
//! foreign code, and they change nothing outside.

use super::fuzzer::literal_cases;
use crate::ast::*;
use crate::json;
use crate::opt::generic_fns::source_callee;
use crate::runtime::inputs::NoInput;
use crate::runtime::sweep::{Subject, seed_of};
use crate::runtime::{Interpreter, Outcome, RuntimeFault};
use crate::smt::{Counterexample, FnVerification, VerifyStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

/// The inputs for one function, and the steps of the interpreter for one run and for all of them.
const INPUTS: usize = 1_000;
const STEPS: usize = 50_000;
const ALL_STEPS: usize = 500_000;
/// A function that ran out of steps this often gets no more inputs.
const MAX_UNFINISHED: usize = 4;

const INTERNAL_ERROR: &str = "the interpreter stopped with an internal error";
const OUT_OF_STEPS: &str = "the runs take more steps than a check has";

/// What the runs say about the proof of one function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recheck {
    pub fn_name: String,
    /// The number of inputs that the body ran on.
    pub runs: usize,
    pub result: RecheckResult,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecheckResult {
    /// No run breaks the contract.
    Agrees,
    /// A run breaks what the proof says. A test that repeats it, if a program can write one.
    Contradicts(Option<String>),
    /// There is no run, for this reason.
    NotRun(String),
}

/// Runs the functions that are proven in `rows`, which are about `m`. The row of a function with a
/// run that breaks its contract gets the status `ProofFailed`.
pub(crate) fn recheck(m: &Module, rows: &mut [FnVerification]) -> Vec<Recheck> {
    let is_proven = |v: &FnVerification| v.status == VerifyStatus::Proven;
    if !rows.iter().any(is_proven) {
        return Vec::new();
    }
    let linked = crate::stdlib::with_referenced_stdlib(m);
    let m = &*linked;
    let unproven = rows.iter().filter(|v| v.status.blocks_codegen());
    let limits = Limits::new(m, unproven.map(|v| v.fn_name.as_str()));

    let mut proven: Vec<_> = rows.iter_mut().filter(|v| is_proven(v)).collect();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let size = proven.len().div_ceil(workers);
    std::thread::scope(|s| {
        let limits = &limits;
        let mut threads = Vec::with_capacity(workers);
        for rows in proven.chunks_mut(size) {
            // The passes before a run recurse as deep as the program is nested.
            let thread = std::thread::Builder::new().stack_size(64 << 20);
            let thread = thread.spawn_scoped(s, move || recheck_rows(m, limits, rows));
            threads.push(thread.expect("cannot start a worker"));
        }
        let results = threads.into_iter().map(|t| t.join());
        let results = results.map(|r| r.expect("a run cannot stop its worker"));
        results.flatten().collect()
    })
}

fn recheck_rows(m: &Module, limits: &Limits, rows: &mut [&mut FnVerification]) -> Vec<Recheck> {
    let reasons = rows.iter().map(|v| limits.reason_not_to_run(&v.fn_name));
    let reasons: Vec<_> = reasons.collect();
    let runs_any = reasons.iter().any(Option::is_none);
    // A bug of the interpreter must not end the check.
    let vm = runs_any.then(|| catch_unwind(AssertUnwindSafe(|| limits.vm(m))));
    let mut vm = vm.and_then(Result::ok);
    let functions = rows.iter().zip(reasons).map(|(row, reason)| {
        if let Some(reason) = reason {
            return Err(reason);
        }
        let vm = vm.as_ref().ok_or(INTERNAL_ERROR)?;
        let f = function(m, vm, &row.fn_name);
        f.ok_or_else(|| "the interpreter has no such function".into())
    });
    let functions: Vec<Result<FnDef, String>> = functions.collect();

    let mut done = Vec::with_capacity(rows.len());
    for (row, f) in rows.iter_mut().zip(&functions) {
        let (runs, result) = match f {
            Err(reason) => (0, RecheckResult::NotRun(reason.clone())),
            Ok(f) => {
                let ran = catch_unwind(AssertUnwindSafe(|| {
                    let vm = vm.take().unwrap_or_else(|| limits.vm(m));
                    recheck_row(m, vm, f, row)
                }));
                match ran {
                    Ok((after, runs, result)) => {
                        vm = Some(after);
                        (runs, result)
                    }
                    Err(_) => (0, RecheckResult::NotRun(INTERNAL_ERROR.into())),
                }
            }
        };
        done.push(Recheck {
            fn_name: row.fn_name.clone(),
            runs,
            result,
        });
    }
    done
}

/// What keeps the runs of a function from saying something about its proof.
struct Limits {
    /// The functions without the proof that they need. The proofs of their callers take their
    /// contracts for granted, so a run must not reach them.
    unproven: Arc<BTreeMap<String, String>>,
    effects: BTreeSet<String>,
    /// The effects that each function declares.
    uses: BTreeMap<String, Vec<String>>,
}

/// The name of the function `fn_name` of a proof in the interpreter.
fn runs_as(fn_name: &str) -> String {
    fn_name.replacen('.', "__", 1)
}

impl Limits {
    fn new<'v>(m: &Module, unproven: impl Iterator<Item = &'v str>) -> Self {
        let unproven = unproven.map(|name| (runs_as(name), name.to_string()));
        let mut limits = Limits {
            unproven: Arc::new(unproven.collect()),
            effects: BTreeSet::new(),
            uses: BTreeMap::new(),
        };
        for item in &m.items {
            match item {
                Item::Effect(e) => {
                    limits.effects.insert(e.name.clone());
                }
                Item::Fn(f) => {
                    limits.uses.insert(f.name.clone(), f.uses.clone());
                }
                Item::Impl(i) => {
                    for f in &i.methods {
                        let name = format!("{}.{}", i.target_ty, f.name);
                        limits.uses.insert(name, f.uses.clone());
                    }
                }
                _ => {}
            }
        }
        limits
    }

    fn reason_not_to_run(&self, fn_name: &str) -> Option<String> {
        let uses = self.uses.get(source_callee(fn_name));
        let mut uses = uses.into_iter().flatten();
        let effect = uses.find(|name| self.effects.contains(*name))?;
        Some(format!("its caller chooses the handler of `{effect}`"))
    }

    fn vm<'m>(&self, m: &'m Module) -> Interpreter<'m> {
        Interpreter::new(m, 0).refusing(self.unproven.clone())
    }
}

/// The function that `name` stands for in the interpreter. `Type.method` is in an `impl`, and the
/// copy of a generic function only in the program that runs.
fn function(m: &Module, vm: &Interpreter, name: &str) -> Option<FnDef> {
    let own = m.items.iter().rev().find_map(|item| match item {
        Item::Fn(f) if f.name == name && f.type_params.is_empty() => Some(f),
        _ => None,
    });
    let runs_as = runs_as(name);
    own.or_else(|| vm.function(&runs_as)).map(|f| FnDef {
        name: runs_as.clone(),
        ..f.clone()
    })
}

/// Whether `fault` breaks something that a proof covers. Any other error comes from the
/// interpreter or from the resources of a run.
fn breaks_a_proof(fault: &RuntimeFault) -> bool {
    match fault {
        RuntimeFault::Overflow(_)
        | RuntimeFault::Underflow(_)
        | RuntimeFault::DivByZero(_)
        | RuntimeFault::RequiresViolated(_)
        | RuntimeFault::EnsuresViolated(_)
        | RuntimeFault::InvariantViolated(_)
        | RuntimeFault::DecreasesViolated(_)
        | RuntimeFault::AssertionFailed(_) => true,
        RuntimeFault::RuntimeError(text) => text.contains("out of bounds"),
        _ => false,
    }
}

/// Shrinking compares the interpreter's exact faults. Recover the expression only
/// after it finishes, using the body of the function as it ran and as written.
fn source_fault(m: &Module, vm: &Interpreter, entry: &str, text: String) -> String {
    use crate::smt::index::{Node, walk_block};
    if !text.contains("__ax_") && !text.contains("__drop") {
        return crate::smt::with_source_names(&text);
    }
    let mut result = None;
    let mut find = |f: &FnDef, name: &str| {
        let name = if source_callee(entry) == name {
            entry
        } else {
            name
        };
        let Some(ran) = vm.function(name) else { return };
        walk_block(&ran.body, &mut |node| {
            let Node::Expr(e) = node else { return };
            let rendered = crate::fmt::format_expr(e);
            let Some(prefix) = text.strip_suffix(&rendered) else {
                return;
            };
            if !prefix.ends_with(" on ") && !prefix.ends_with(": ") {
                return;
            }
            if let Some(source) = crate::smt::original_expr(&f.body, e) {
                let shown = format!("{prefix}{}", crate::fmt::format_expr(source));
                if result.as_ref().is_some_and(|prior| *prior != shown) {
                    result = Some(text.clone());
                } else {
                    result = Some(shown);
                }
            }
        });
    };
    for item in &m.items {
        match item {
            Item::Fn(f) => find(f, &f.name),
            Item::Impl(i) => {
                for f in &i.methods {
                    find(f, &format!("{}__{}", i.target_ty, f.name));
                }
            }
            _ => {}
        }
    }
    crate::smt::with_source_names(&result.unwrap_or(text))
}

fn recheck_row<'m>(
    m: &'m Module,
    vm: Interpreter<'m>,
    f: &'m FnDef,
    row: &mut FnVerification,
) -> (Interpreter<'m>, usize, RecheckResult) {
    let mut subject = Subject::in_vm(vm, m, f).with_steps(STEPS);
    let (mut runs, mut steps, mut unfinished) = (0, 0, 0);
    let mut reason = None;
    let mut cases = literal_cases(&mut subject).into_iter();
    let inputs = match f.params.is_empty() && f.uses.is_empty() {
        // Every run does the same.
        true => 1,
        false => INPUTS,
    };
    for nth in 0..inputs {
        steps += subject.take_steps();
        if unfinished == MAX_UNFINISHED || steps > ALL_STEPS {
            reason.get_or_insert_with(|| OUT_OF_STEPS.into());
            break;
        }
        let seed = seed_of(nth as u64);
        let case = match cases.next() {
            Some(case) => case,
            None => match subject.case(seed) {
                Ok(case) => case,
                Err(NoInput::Refused) => continue,
                Err(NoInput::Unsupported(ty)) => {
                    reason = Some(format!("the fuzzer cannot make inputs of type {ty}"));
                    break;
                }
            },
        };
        match subject.outcome(&case, seed) {
            Outcome::Fault(RuntimeFault::DeclaredFail(..))
            | Outcome::Value(_)
            | Outcome::Exit(_) => runs += 1,
            Outcome::Rejected(_) => {}
            Outcome::Fault(fault) if breaks_a_proof(&fault) => {
                let (case, fault) = subject.shrink(&case, seed, fault.display());
                let vm = subject.into_vm();
                let fault = source_fault(m, &vm, &f.name, fault);
                // A test can call neither a method nor the copy of a generic function by this name.
                let has_name = f.name == row.fn_name && source_callee(&f.name) == f.name;
                let test = case.regression_test(f).filter(|_| has_name);
                row.status = VerifyStatus::ProofFailed;
                row.note = Some(
                    "Tier 1 proved this function, but a run in the interpreter breaks it. This is a \
                     bug in the compiler, so please report it with this function"
                        .into(),
                );
                row.counterexample = Some(Counterexample {
                    violated_clause: fault,
                    fault: "proof_contradicted_by_run".into(),
                    values: case.describe(&f.params),
                    suggested_constraints: Vec::new(),
                });
                return (vm, runs + 1, RecheckResult::Contradicts(test));
            }
            Outcome::Fault(fault) | Outcome::Inconclusive(fault) => {
                reason = Some(match fault {
                    RuntimeFault::StepLimitExceeded => OUT_OF_STEPS.into(),
                    fault => fault.display(),
                });
                unfinished += 1;
            }
        }
    }
    let vm = subject.into_vm();
    let result = match runs {
        0 => {
            let none = || "no generated input satisfied `requires`".into();
            RecheckResult::NotRun(source_fault(m, &vm, &f.name, reason.unwrap_or_else(none)))
        }
        _ => RecheckResult::Agrees,
    };
    (vm, runs, result)
}

impl Recheck {
    pub(crate) fn human(&self) -> String {
        match &self.result {
            RecheckResult::Agrees => format!("{} runs agree with the proof", self.runs),
            RecheckResult::Contradicts(test) => {
                let test = test.as_deref().unwrap_or_default();
                let test = test.lines().map(|line| format!("\n        {line}"));
                format!(
                    "run {} breaks the proof{}",
                    self.runs,
                    test.collect::<String>()
                )
            }
            RecheckResult::NotRun(reason) => format!("no run: {reason}"),
        }
    }
}

/// The rechecks as a JSON array.
pub(crate) fn render_json(rechecks: &[Recheck]) -> String {
    let rows = rechecks.iter().map(|r| {
        let (result, reason, test) = match &r.result {
            RecheckResult::Agrees => ("AGREES", None, None),
            RecheckResult::Contradicts(test) => ("CONTRADICTS", None, test.as_deref()),
            RecheckResult::NotRun(reason) => ("NOT_RUN", Some(reason.as_str()), None),
        };
        let text = |text: Option<&str>| text.map_or("null".into(), json::esc);
        format!(
            "{{\"fn\": {}, \"result\": {}, \"runs\": {}, \"reason\": {}, \"regression_test\": {}}}",
            json::esc(&r.fn_name),
            json::esc(result),
            r.runs,
            text(reason),
            text(test)
        )
    });
    json::raw_array(&rows.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_module;
    use crate::smt::verify_module;
    use RecheckResult::{Agrees, Contradicts, NotRun};
    use VerifyStatus::{ProofFailed, Proven};

    include!("../../tests/support/proof_cases.rs");

    fn check(source: &str, inject: bool) -> (FnVerification, Recheck) {
        let m = parse_module(source).unwrap();
        let mut rows = verify_module(&m);
        let i = rows.iter().position(|v| v.fn_name == "f").unwrap();
        if inject {
            rows[i].status = Proven;
            rows[i].counterexample = None;
        }
        assert_eq!(rows[i].status, Proven, "{source}\n{rows:?}");
        let runs = recheck(&m, &mut rows);
        if let Some(ce) = &rows[i].counterexample {
            let params = m
                .items
                .iter()
                .find_map(|it| match it {
                    Item::Fn(f) if f.name == "f" => Some(&f.params),
                    _ => None,
                })
                .unwrap();
            for p in params {
                assert!(!ce.values[&p.name].is_empty(), "{source}\n{ce:?}");
            }
        }
        let run = runs.into_iter().find(|r| r.fn_name == "f").unwrap();
        (rows.remove(i), run)
    }

    #[test]
    fn a_run_can_overturn_a_proof() {
        for source in [
            CHANGED_TAKE,
            MOVED_VECTOR,
            NESTED_VECTOR,
            CLEAR_MAP,
            GENERIC_DROP,
            METHOD_LOOP,
            FAULTING_DROP,
            USER_NEW,
            SHADOWED_PARAMETER,
            SIGNED_JOIN,
            LOOP_CONDITION,
        ] {
            let (row, run) = check(source, true);
            assert_eq!(row.status, ProofFailed, "{source}\n{run:?}");
            let ce = row.counterexample.unwrap();
            assert_eq!(ce.fault, "proof_contradicted_by_run");
            assert!(!ce.violated_clause.is_empty());
            assert!(run.runs > 0);
            let Contradicts(Some(test)) = run.result else {
                panic!("{source}\n{run:?}")
            };
            assert!(
                test.contains("test \"fuzz_regression_f\"") && test.contains("= f("),
                "{test}"
            );
        }
    }

    #[test]
    fn recheck_reports_the_source_field_access_for_a_dropped_temporary() {
        let source = "module m
            struct D { n: u64 }
            impl Drop for D { fn drop(self) { 1 / self.n; } }
            fn mk(n: u64) -> D { new D { n: n } }
            fn f() -> u64 ensures { true } { 1 / mk(0).n }
            fn main() -> u64 { f() }";
        let (row, run) = check(source, true);
        assert_eq!(row.status, ProofFailed, "{run:?}");
        assert!(matches!(run.result, Contradicts(_)), "{run:?}");
        let ce = row.counterexample.unwrap();
        assert_eq!(ce.fault, "proof_contradicted_by_run");
        assert!(ce.violated_clause.contains("mk(0).n"), "{ce:?}");
        assert!(!ce.violated_clause.contains("__ax_"), "{ce:?}");
    }

    #[test]
    fn rechecking_a_proof_is_repeatable() {
        let source = "module m
            fn f(n: u64) -> u64 requires { n < 50 } ensures |r| { r == n + 1 } { n + 1 }";
        let (row, run) = check(source, false);
        assert_eq!(row.status, Proven);
        assert_eq!(run.result, Agrees);
        assert!(run.runs > 0);
        assert_eq!(run, check(source, false).1);
    }

    #[test]
    fn a_generic_copy_cannot_refute_its_proof_by_calling_an_unproven_function() {
        let source = "module m
            struct Boxed<T> { v: T }
            fn g() -> u64 ensures |r| { r == 1 } { 2 }
            fn f<T>(x: T) -> u64 ensures |r| { r == 1 } {
                let b = new Boxed<u64> { v: 0 };
                g()
            }
            fn main() -> u64 { f(0) }";
        let m = parse_module(source).unwrap();
        let mut rows = verify_module(&m);
        let runs = recheck(&m, &mut rows);
        assert!(
            runs.iter().all(|r| !matches!(r.result, Contradicts(_))),
            "{runs:?}"
        );
        assert!(
            runs.iter()
                .any(|r| r.result == NotRun("it calls `g`, which is not proven".into())),
            "{runs:?}"
        );
    }

    #[test]
    fn faults_in_a_loop_measure_do_not_refute_the_proof() {
        for source in [
            "module m
             fn f() -> u64 ensures |r| { r == 2 } {
                 let mut i = 0;
                 while i < 2 invariant { i <= 2 } decreases { 0 - i + 2 } { i = i + 1; }
                 i
             }
             fn main() -> u64 { f() }",
            "module m
             fn f(x0: i64) -> i64 requires { x0 <= 0 } ensures |r| { r == 0 } {
                 let mut x = x0;
                 while x < 0 invariant { x <= 0 } decreases { -x } { x = 0; }
                 x
             }
             fn main() -> i64 { f(-9223372036854775808) }",
            "module m
             fn f(k: u64) -> u64 ensures |r| { r == 1 } {
                 let mut i = 1;
                 while i > 0 invariant { i <= 1 } decreases { (1 / k) * 0 + i } { i -= 1; }
                 1
             }
             fn main() -> u64 { f(0) }",
        ] {
            let (row, run) = check(source, false);
            assert_eq!(row.status, Proven, "{source}\n{row:?}");
            assert_eq!(run.result, Agrees, "{source}");
            assert!(run.runs > 0);
        }
    }

    #[test]
    fn an_inconclusive_run_keeps_the_proof() {
        for (source, reason) in [
            // These calls never end. The depth limit alone cannot refute the proof.
            (
                RECURSIVE_CLAUSE,
                "runtime error: more than 10000 calls deep",
            ),
            (
                RECURSIVE_INVARIANT,
                "runtime error: more than 10000 calls deep",
            ),
            (CALLBACK, "its caller chooses the handler of `E`"),
            (
                "module m
             extern fn probe() -> u64 uses { Ffi };
             fn f() -> u64 uses { Ffi } ensures { true } { probe() }",
                "it calls the foreign function `probe`",
            ),
            (
                "module m
             fn g() -> u64 ensures |r| { r == 1 } { 2 }
             fn f() -> u64 ensures |r| { r == 1 } { g() }",
                "it calls `g`, which is not proven",
            ),
            (
                "module m
             fn g() -> u64 ensures |r| { r == 1 } { 2 }
             struct D { a: u64 }
             impl Drop for D { fn drop(self) { g(); } }
             fn f() ensures { true } { let d = new D { a: 1 }; }
             fn main() { f() }",
                "it calls `g`, which is not proven",
            ),
            (
                "module m
             extern fn my_unknown_c_fn(x: i32) -> unit;
             struct Good { n: i32 }
             impl Drop for Good { fn drop(self) uses { Ffi } { my_unknown_c_fn(self.n); } }
             fn f(n: i32) uses { Ffi } ensures { true } { let g = new Good { n: n }; }",
                "it calls the foreign function `my_unknown_c_fn`",
            ),
            (
                "module m
             fn spin(n: u64) -> bool ensures |r| { r == (n / 2 == 123456789) } {
                 let mut i: u64 = 0;
                 while i < 500 invariant { i <= 500 } decreases { 500 - i } { i += 1; }
                 n / 2 == 123456789
             }
             type Rare = u64 where spin(self);
             fn f(x: Rare) -> u64 ensures |r| { r == 0 } { 0 }",
                "the runs take more steps than a check has",
            ),
            (
                "module m
             fn f(n: u64) requires { n / 2 == 123456789 } ensures { true } { }",
                "no generated input satisfied `requires`",
            ),
        ] {
            let (row, run) = check(
                source,
                matches!(source, CALLBACK | RECURSIVE_CLAUSE | RECURSIVE_INVARIANT),
            );
            assert_eq!(row.status, Proven, "{source}\n{row:?}");
            assert!(row.counterexample.is_none());
            assert_eq!(run.runs, 0, "{source}");
            assert_eq!(run.result, NotRun(reason.into()), "{source}");
        }
    }
}
