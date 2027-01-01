//! The fuzzer (`axiom fuzz` / MCP `axiom_fuzz`).
//!
//! It gives each function three kinds of inputs, until one breaks the contract or stops the
//! program:
//!   1. The numbers in the text of the function and the ones next to them, so that a branch like
//!      `if x == 1337` is reached at once.
//!   2. Random cases in a native loop (`runtime::sweep`), millions of them in a second.
//!   3. Random cases in the interpreter, for functions that the native loop does not support.
//!
//! A failing case shrinks to a simple one and becomes a test.

use crate::ast::*;
use crate::json;
use crate::parser::parse_module;
use crate::runtime::inputs::{Case, Input, NoInput};
use crate::runtime::sweep::{NativeRun, Subject, Verdict, seed_after, seed_of};
use crate::smt::{FnVerification, VerifyStatus};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct FuzzFinding {
    pub fn_name: String,
    pub failing_iter: u64,
    pub shrunk_inputs: Vec<(String, String)>,
    pub fault: String,
    /// Empty if a program cannot write the inputs.
    pub regression_test: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuzzStatus {
    Passed,
    Failed,
    /// The fuzzer has no evidence for the function or against it.
    Inconclusive,
}

impl FuzzStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            FuzzStatus::Passed => "PASSED",
            FuzzStatus::Failed => "FAILED",
            FuzzStatus::Inconclusive => "INCONCLUSIVE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnFuzzReport {
    pub fn_name: String,
    pub engine: String, // "literals" | "jit_native" | "interpreter"
    pub status: FuzzStatus,
    /// Why the status is `Inconclusive`.
    pub reason: Option<String>,
    /// The number of inputs, with the ones that `requires` rejects.
    pub iterations_run: u64,
    /// The number of inputs that the body ran on.
    pub executed: u64,
    pub elapsed_us: u128,
    pub execs_per_sec: f64,
    pub finding: Option<FuzzFinding>,
}

#[derive(Debug, Clone)]
pub struct FuzzReport {
    pub module_name: String,
    pub total_iterations: u64,
    pub total_elapsed_us: u128,
    pub overall_execs_per_sec: f64,
    /// Every function has the status `Passed`, and there is at least one.
    pub all_passed: bool,
    pub functions: Vec<FnFuzzReport>,
}

impl FuzzReport {
    /// Whether an input was found that breaks a function.
    pub fn found_bug(&self) -> bool {
        self.with_status(FuzzStatus::Failed).next().is_some()
    }

    /// The functions without a proof for which the fuzzer has no evidence either.
    pub(crate) fn unchecked(&self, proofs: &[FnVerification]) -> Vec<String> {
        let proven = |name: &str| {
            let mut proven = proofs.iter().filter(|v| v.status == VerifyStatus::Proven);
            proven.any(|v| v.fn_name == name)
        };
        let unchecked = self.with_status(FuzzStatus::Inconclusive);
        let unchecked = unchecked.filter(|f| !proven(&f.fn_name));
        unchecked.map(|f| f.fn_name.clone()).collect()
    }

    pub(crate) fn with_status(&self, status: FuzzStatus) -> impl Iterator<Item = &FnFuzzReport> {
        self.functions.iter().filter(move |f| f.status == status)
    }
}

/// The interpreter runs at most this many random cases for a function.
const INTERPRETED: u64 = 2_000;
/// The random cases that the interpreter runs before the native loop does.
const BEFORE_NATIVE: u64 = 16;
/// The literal inputs of a function with one number, and of each of the first two numbers.
const LITERALS: usize = 512;
const LITERALS_OF_TWO: usize = 24;
const MAX_INCONCLUSIVE: usize = 4;
/// The steps of one case. All cases without a result together take as many as one run elsewhere.
const STEPS: usize = 10_000_000 / MAX_INCONCLUSIVE;

pub fn fuzz_source(
    src: &str,
    target_fn: Option<&str>,
    iterations: u64,
) -> Result<FuzzReport, String> {
    let m = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    if let Some(name) = target_fn {
        let f = m.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        });
        let f = f.ok_or_else(|| format!("no function `{name}` in module `{}`", m.name))?;
        if !f.type_params.is_empty() {
            return Err(format!(
                "`{name}` is generic; fuzz a function that calls it"
            ));
        }
    }
    Ok(fuzz_module(&m, target_fn, iterations))
}

/// Fuzzes `target_fn`, or every function with an `ensures`.
pub(crate) fn fuzz_module(m: &Module, target_fn: Option<&str>, iterations: u64) -> FuzzReport {
    let started = Instant::now();
    let iterations = iterations.max(64);
    let mut functions = Vec::new();
    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        let wanted = match target_fn {
            Some(name) => f.name == name,
            None => f.name != "main" && !f.ensures.is_empty(),
        };
        if wanted && f.type_params.is_empty() {
            functions.push(fuzz_fn(m, f, iterations));
        }
    }
    let total_elapsed_us = started.elapsed().as_micros().max(1);
    let total_iterations = functions.iter().map(|f| f.iterations_run).sum();
    FuzzReport {
        module_name: m.name.clone(),
        total_iterations,
        total_elapsed_us,
        overall_execs_per_sec: per_second(total_iterations, total_elapsed_us),
        all_passed: !functions.is_empty()
            && functions.iter().all(|f| f.status == FuzzStatus::Passed),
        functions,
    }
}

fn per_second(count: u64, elapsed_us: u128) -> f64 {
    count as f64 * 1_000_000.0 / elapsed_us as f64
}

/// The inputs of one function so far.
struct Progress {
    started: Instant,
    engine: &'static str,
    tried: u64,
    executed: u64,
    /// Why inputs said nothing.
    undecided: Vec<String>,
}

impl Progress {
    fn report(
        &self,
        f: &FnDef,
        finding: Option<FuzzFinding>,
        reason: Option<String>,
    ) -> FnFuzzReport {
        let reason = match (&finding, reason.or_else(|| self.undecided.last().cloned())) {
            (Some(_), _) => None,
            (None, Some(reason)) => Some(reason),
            (None, None) if self.executed == 0 => {
                Some("no generated input satisfied `requires`".into())
            }
            (None, None) => None,
        };
        let elapsed_us = self.started.elapsed().as_micros().max(1);
        FnFuzzReport {
            fn_name: f.name.clone(),
            engine: self.engine.into(),
            status: match (&finding, &reason) {
                (Some(_), _) => FuzzStatus::Failed,
                (None, Some(_)) => FuzzStatus::Inconclusive,
                (None, None) => FuzzStatus::Passed,
            },
            reason,
            iterations_run: self.tried,
            executed: self.executed,
            elapsed_us,
            execs_per_sec: per_second(self.tried, elapsed_us),
            finding,
        }
    }

    /// Runs `case` in the interpreter. Returns the finding if it fails.
    fn try_case(&mut self, subject: &mut Subject, case: &Case, seed: u64) -> Option<FuzzFinding> {
        self.tried += 1;
        match subject.run(case, seed) {
            Verdict::Holds => self.executed += 1,
            Verdict::Rejected => {}
            Verdict::Inconclusive(reason) => self.undecided.push(reason),
            Verdict::Failed(fault) => {
                self.executed += 1;
                return Some(self.finding(subject, case, seed, fault));
            }
        }
        None
    }

    fn finding(&self, subject: &mut Subject, case: &Case, seed: u64, fault: String) -> FuzzFinding {
        let (shrunk, fault) = subject.shrink(case, seed, fault);
        let f = subject.f;
        let inputs = shrunk.describe(&f.params);
        let in_order = f
            .params
            .iter()
            .map(|p| (p.name.clone(), inputs[&p.name].clone()));
        FuzzFinding {
            fn_name: f.name.clone(),
            failing_iter: self.tried,
            shrunk_inputs: in_order.collect(),
            fault,
            regression_test: shrunk.regression_test(f).unwrap_or_default(),
        }
    }
}

fn fuzz_fn(m: &Module, f: &FnDef, iterations: u64) -> FnFuzzReport {
    let mut subject = Subject::new(m, f).with_steps(STEPS);
    let mut progress = Progress {
        started: Instant::now(),
        engine: "literals",
        tried: 0,
        executed: 0,
        undecided: Vec::new(),
    };
    for (nth, case) in literal_cases(&mut subject).into_iter().enumerate() {
        if let Some(finding) = progress.try_case(&mut subject, &case, seed_of(nth as u64)) {
            return progress.report(f, Some(finding), None);
        }
        if progress.undecided.len() == MAX_INCONCLUSIVE {
            return progress.report(f, None, None);
        }
    }

    for nth in 0..iterations.min(INTERPRETED) {
        let seed = seed_of(nth);
        // Native code has no step budget, so a function that ran out of steps stays here.
        if nth == BEFORE_NATIVE && progress.undecided.is_empty() {
            match subject.run_native(seed, iterations - nth) {
                NativeRun::Holds(ran) => {
                    progress.engine = "jit_native";
                    progress.tried += iterations - nth;
                    progress.executed += ran;
                    return progress.report(f, None, None);
                }
                NativeRun::Failed(failure) => {
                    progress.engine = "jit_native";
                    progress.tried += failure.index + 1;
                    progress.executed += failure.ran_before + 1;
                    let seed = seed_after(seed, failure.index);
                    let finding =
                        progress.finding(&mut subject, &failure.case, seed, failure.fault);
                    return progress.report(f, Some(finding), None);
                }
                NativeRun::Declined => {}
            }
        }
        progress.engine = "interpreter";
        let case = match subject.case(seed) {
            Ok(case) => case,
            Err(NoInput::Refused) => {
                progress.tried += 1;
                continue;
            }
            Err(NoInput::Unsupported(ty)) => {
                let reason = format!("cannot make inputs of type {ty}");
                return progress.report(f, None, Some(reason));
            }
        };
        if let Some(finding) = progress.try_case(&mut subject, &case, seed) {
            return progress.report(f, Some(finding), None);
        }
        if progress.undecided.len() == MAX_INCONCLUSIVE {
            break;
        }
    }
    progress.report(f, None, None)
}

/// Cases with the numbers that the function compares with, for its first two integers.
pub(super) fn literal_cases(subject: &mut Subject) -> Vec<Case> {
    let mut numbers = Vec::new();
    // The numbers of the program come before the ones that every function gets.
    let own = subject.inputs.numbers.iter();
    let own = own.flat_map(|n| [*n, n.saturating_sub(1), n.saturating_add(1)]);
    for n in own.chain([0, 1, 2, 3, 7, 15, 31, 63, 100, 255, 1024, 65535]) {
        if !numbers.contains(&n) {
            numbers.push(n);
        }
    }
    let Some((base, places)) = (0..64).find_map(|nth| {
        let case = subject.case(seed_of(nth)).ok()?;
        let integer = |arg: &Input| matches!(arg, Input::U64(_) | Input::I64(_));
        let places = (0..case.args.len()).filter(|&i| integer(&case.args[i]));
        let places: Vec<_> = places.take(2).collect();
        Some((case, places))
    }) else {
        return Vec::new();
    };
    let with = |case: &Case, place: usize, n: i128| {
        let mut case = case.clone();
        case.args[place] = match case.args[place] {
            Input::U64(_) => Input::U64(n.try_into().ok()?),
            _ => Input::I64(n.try_into().ok()?),
        };
        Some(case)
    };
    let cases: Vec<Case> = match places[..] {
        [one] => {
            numbers.truncate(LITERALS);
            numbers
                .iter()
                .filter_map(|&n| with(&base, one, n))
                .collect()
        }
        [one, two] => {
            numbers.truncate(LITERALS_OF_TWO);
            let firsts = numbers.iter().filter_map(|&n| with(&base, one, n));
            firsts
                .flat_map(|case| {
                    let cases = numbers.iter().filter_map(|&n| with(&case, two, n));
                    cases.collect::<Vec<_>>()
                })
                .collect()
        }
        _ => Vec::new(),
    };
    let accepted = cases.into_iter().filter(|case| subject.accepts(case));
    accepted.collect()
}

pub fn render_fuzz_human(rep: &FuzzReport) -> String {
    let mut out = format!(
        "=== Axiom Fuzzer: module `{}` ===\n  Total: {} iterations in {:.2} ms ({:.0} execs/sec) | all_passed={}\n",
        rep.module_name,
        rep.total_iterations,
        rep.total_elapsed_us as f64 / 1000.0,
        rep.overall_execs_per_sec,
        rep.all_passed
    );
    if rep.functions.is_empty() {
        out.push_str(
            "  FUZZ_INCONCLUSIVE: no function has an `ensures`. Name one with `--fn` to look for faults.\n",
        );
    }
    for f in &rep.functions {
        if let Some(ref find) = f.finding {
            let kvs: Vec<String> = find
                .shrunk_inputs
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            out.push_str(&format!(
                "  ✗ FUZZ_FAIL {} [{}] at iter #{} ({:.0} execs/s): {} | shrunk: [{}]\n",
                f.fn_name,
                f.engine,
                find.failing_iter,
                f.execs_per_sec,
                find.fault,
                kvs.join(", "),
            ));
            if !find.regression_test.is_empty() {
                out.push_str(&format!(
                    "    regression:\n      {}\n",
                    find.regression_test.replace('\n', "\n      ")
                ));
            }
        } else if let Some(reason) = &f.reason {
            out.push_str(&format!(
                "  ? FUZZ_INCONCLUSIVE {} [{}]: {} ({} of {} inputs executed)\n",
                f.fn_name, f.engine, reason, f.executed, f.iterations_run
            ));
        } else {
            out.push_str(&format!(
                "  ✓ FUZZ_PASS {} [{}]: {} iters, {} executed, in {:.2} ms ({:.0} execs/sec, 0 violations)\n",
                f.fn_name,
                f.engine,
                f.iterations_run,
                f.executed,
                f.elapsed_us as f64 / 1000.0,
                f.execs_per_sec
            ));
        }
    }
    out
}

pub fn render_fuzz_json(rep: &FuzzReport) -> String {
    let fns_json: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            let finding_json = match &f.finding {
                Some(find) => {
                    let inputs: Vec<String> = find
                        .shrunk_inputs
                        .iter()
                        .map(|(k, v)| format!("{}: {}", json::esc(k), json::esc(v)))
                        .collect();
                    format!(
                        "{{\"failing_iter\": {}, \"fault\": {}, \"shrunk_inputs\": {{{}}}, \"regression_test\": {}}}",
                        find.failing_iter,
                        json::esc(&find.fault),
                        inputs.join(", "),
                        json::esc(&find.regression_test)
                    )
                }
                None => "null".into(),
            };
            let reason = f.reason.as_deref().map_or("null".into(), json::esc);
            format!(
                "{{\"fn\": {}, \"engine\": {}, \"status\": {}, \"reason\": {}, \"iterations_run\": {}, \"executed\": {}, \"elapsed_us\": {}, \"execs_per_sec\": {:.1}, \"finding\": {}}}",
                json::esc(&f.fn_name),
                json::esc(&f.engine),
                json::esc(f.status.as_str()),
                reason,
                f.iterations_run,
                f.executed,
                f.elapsed_us,
                f.execs_per_sec,
                finding_json
            )
        })
        .collect();
    format!(
        "{{\n  \"module\": {},\n  \"total_iterations\": {},\n  \"total_elapsed_us\": {},\n  \"overall_execs_per_sec\": {:.1},\n  \"all_passed\": {},\n  \"functions\": {}\n}}",
        json::esc(&rep.module_name),
        rep.total_iterations,
        rep.total_elapsed_us,
        rep.overall_execs_per_sec,
        rep.all_passed,
        json::raw_array(&fns_json)
    )
}
