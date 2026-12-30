use crate::ast::*;
use crate::runtime::inputs::{Case, NoInput};
use crate::runtime::sweep::{seed_after, seed_of, NativeFailure, NativeRun, Subject, Verdict};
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
    pub status: String, // "SIM_VERIFIED" | "SIM_FAILED" | "SIM_INCONCLUSIVE"
    pub seeds_tested: usize,
    pub valid_cases_run: usize,
    pub failure: Option<SimFailure>,
    /// Why the simulation says nothing about the function.
    pub inconclusive: Option<String>,
}

pub fn simulate_module(m: &Module, seeds: usize, fixed_seed: Option<u64>) -> Vec<FnSimReport> {
    simulate_module_with_mode(m, seeds, fixed_seed, false)
}

/// The interpreter runs this many cases before the native loop starts.
const JIT_PREFIX: usize = 16;
/// After this many cases without a result, more of them are a waste of time.
const MAX_OUT_OF_STEPS: usize = 4;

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
        let count = count
            .parse::<usize>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("invalid JIT replay length")?;
        let mut subject = m
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == name => Some(Subject::new(m, f)),
                _ => None,
            })
            .filter(Subject::has_native_form)
            .ok_or("missing or unsupported JIT replay target")?;
        // Never silently replace a native replay with a fresh interpreter input.
        let report = jit_report(&mut subject, base, count, 0, 0)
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

/// Run deterministic simulation testing across `m`. With `use_jit`, native code runs the cases of
/// the functions that it supports, and the interpreter runs the other ones and makes failing cases
/// simpler. Both try the same cases.
pub fn simulate_module_with_mode(
    m: &Module,
    seeds: usize,
    fixed_seed: Option<u64>,
    use_jit: bool,
) -> Vec<FnSimReport> {
    let mut reports = Vec::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.requires.is_empty() || !f.ensures.is_empty() {
                reports.push(simulate_fn(m, f, seeds, fixed_seed, use_jit));
            }
        }
    }
    reports
}

fn simulate_fn(
    m: &Module,
    f: &FnDef,
    seeds: usize,
    fixed_seed: Option<u64>,
    use_jit: bool,
) -> FnSimReport {
    if !f.type_params.is_empty() {
        let reason = "a generic function has no inputs of its own".into();
        return report(f, 0, 0, Some(reason));
    }
    let mut subject = Subject::new(m, f);
    let count = if fixed_seed.is_some() { 1 } else { seeds };
    let mut valid_runs = 0;
    let mut out_of_steps = 0;
    for idx in 0..count {
        let seed = fixed_seed.unwrap_or_else(|| seed_of(idx as u64));
        if idx == JIT_PREFIX && use_jit && out_of_steps == 0 {
            if let Some(report) = jit_report(&mut subject, seed, count - idx, idx, valid_runs) {
                return report;
            }
            // The native compiler declined. Continue with the same sequence.
        }
        let case = match subject.case(seed) {
            Ok(case) => case,
            Err(NoInput::Refused) => continue,
            Err(NoInput::Unsupported(ty)) => {
                let reason = format!("cannot make inputs of type {ty}");
                return report(f, idx, valid_runs, Some(reason));
            }
        };
        match subject.run(&case, seed) {
            Verdict::Holds => valid_runs += 1,
            Verdict::Rejected => {}
            Verdict::OutOfSteps => {
                out_of_steps += 1;
                if out_of_steps == MAX_OUT_OF_STEPS {
                    return report(f, idx + 1, valid_runs, Some(OUT_OF_STEPS.into()));
                }
            }
            Verdict::Failed(fault) => {
                let (shrunk, _) = subject.shrink(&case, seed, fault.clone());
                let replay_seed = format!("sim://0x{seed:016x}");
                let failure = failure(f, replay_seed, fault, &case, &shrunk);
                return failed(f, idx + 1, valid_runs + 1, failure);
            }
        }
    }
    let reason = (out_of_steps > 0).then(|| OUT_OF_STEPS.into());
    report(f, count, valid_runs, reason)
}

const OUT_OF_STEPS: &str = "the step budget of the interpreter ran out";

fn failure(
    f: &FnDef,
    replay_seed: String,
    fault: String,
    original: &Case,
    shrunk: &Case,
) -> SimFailure {
    SimFailure {
        replay_seed,
        fault,
        original_inputs: original.describe(&f.params),
        shrunk_inputs: shrunk.describe(&f.params),
    }
}

fn failed(
    f: &FnDef,
    seeds_tested: usize,
    valid_cases_run: usize,
    failure: SimFailure,
) -> FnSimReport {
    FnSimReport {
        fn_name: f.name.clone(),
        status: "SIM_FAILED".into(),
        seeds_tested,
        valid_cases_run,
        failure: Some(failure),
        inconclusive: None,
    }
}

/// A report without a failure.
fn report(
    f: &FnDef,
    seeds_tested: usize,
    valid_cases_run: usize,
    inconclusive: Option<String>,
) -> FnSimReport {
    let inconclusive = inconclusive.or_else(|| {
        (valid_cases_run == 0).then(|| "no generated input satisfied `requires`".into())
    });
    FnSimReport {
        fn_name: f.name.clone(),
        status: if inconclusive.is_some() {
            "SIM_INCONCLUSIVE"
        } else {
            "SIM_VERIFIED"
        }
        .into(),
        seeds_tested,
        valid_cases_run,
        failure: None,
        inconclusive,
    }
}

fn jit_report(
    subject: &mut Subject,
    base: u64,
    count: usize,
    prefix: usize,
    valid: usize,
) -> Option<FnSimReport> {
    let f = subject.f;
    let NativeFailure {
        index,
        ran_before,
        fault,
        case,
    } = match subject.run_native(base, count as u64) {
        NativeRun::Holds(ran) => {
            return Some(report(f, prefix + count, valid + ran as usize, None))
        }
        NativeRun::Failed(failure) => failure,
        NativeRun::Declined => return None,
    };
    let (shrunk, _) = subject.shrink(&case, seed_after(base, index), fault.clone());
    let count = index as usize + 1;
    let replay_seed = format!("sim://0x{base:016x}/jit/{count}/{}", f.name);
    let failure = failure(f, replay_seed, fault, &case, &shrunk);
    let ran = valid + ran_before as usize + 1;
    Some(failed(f, prefix + count, ran, failure))
}
