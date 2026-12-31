//! Z3 SMT-LIB2 script emission, query execution, and model counterexample parsing.

use super::*;

pub(super) enum Z3Outcome {
    Unsat,
    Sat(BTreeMap<String, String>),
    Unknown(String),
}

/// Declare only the symbols used by a query, in dependency order.
fn declare_terms<'a>(
    script: &mut String,
    symbols: &'a Symbols,
    terms: impl IntoIterator<Item = &'a String>,
) {
    if symbols.floats {
        script.push_str("(set-logic QF_BVFP)\n");
    }
    for i in symbols.reached_by(terms) {
        let Symbol {
            name, sort, term, ..
        } = &symbols.list[i];
        script.push_str(&match term {
            Some(term) => format!("(define-fun {name} () {sort} {term})\n"),
            None => format!("(declare-const {name} {sort})\n"),
        });
    }
}

/// The entry assumptions need a witness. Keep this query independent of the
/// body so candidate postconditions can reuse the same solver cache entry.
pub(super) fn check_preconditions(
    symbols: &Symbols,
    assumptions: &[String],
    allow_bv: bool,
) -> Result<(), (VerifyStatus, String)> {
    if allow_bv {
        if let Some(reply) = bv::entry(symbols, assumptions) {
            return classify_preconditions(Ok(reply));
        }
    }
    let mut script = String::from("(set-option :rlimit 5000000)\n");
    declare_terms(&mut script, symbols, assumptions);
    for a in assumptions {
        script.push_str(&format!("(assert {a})\n"));
    }
    script.push_str("(check-sat)\n");
    classify_preconditions(crate::verify::solver::query(&script, None))
}

fn classify_preconditions(
    reply: Result<z3_pool::Z3Reply, String>,
) -> Result<(), (VerifyStatus, String)> {
    let reason = match reply {
        Ok(r) if r.status == "sat" => return Ok(()),
        Ok(r) if r.status == "unsat" => {
            return Err((
                VerifyStatus::ProofFailed,
                "UNSATISFIABLE_PRECONDITION: no input satisfies the parameter types, refinements and requires clauses together".into(),
            ));
        }
        Ok(r) => r.status,
        Err(e) => e,
    };
    Err((
        VerifyStatus::FallbackSim,
        format!("PRECONDITION_UNKNOWN: could not establish satisfiability of the entry assumptions ({reason})"),
    ))
}

#[cfg(test)]
mod tests;

// The exported problem, batched precheck and individual model query must
// ask for the same counterexample, including path-local assumptions.
fn assert_counterexample(script: &mut String, ob: &Obligation) {
    use std::fmt::Write;
    for assumption in ob.extra_assumptions.iter().chain(&ob.path_conds) {
        writeln!(script, "(assert {assumption})").unwrap();
    }
    writeln!(script, "(assert (not {}))", ob.assertion).unwrap();
}

pub(super) fn proof_problem(symbols: &Symbols, ob: &Obligation) -> String {
    let mut script = String::from("(set-logic QF_LIA)\n");
    let terms = ob
        .extra_assumptions
        .iter()
        .chain(&ob.path_conds)
        .chain([&ob.assertion]);
    declare_terms(&mut script, symbols, terms);
    assert_counterexample(&mut script, ob);
    script.push_str("(check-sat)\n");
    script
}

/// Batch-verify multiple obligations of one function using a single Z3 `(push 1)/(pop 1)`
/// script sharing all symbol declarations. Returns per-obligation status strings (`"unsat"`,
/// `"sat"`, `"unknown"`), letting the caller skip individual Z3 queries for every `"unsat"`.
pub(super) fn batch_precheck_obligations(
    symbols: &Symbols,
    obs: &[&Obligation],
) -> Option<Vec<String>> {
    if obs.len() < 2 {
        return None;
    }
    let mut header = String::new();
    header.push_str("(set-option :rlimit 5000000)\n");
    let terms = obs.iter().flat_map(|ob| {
        ob.extra_assumptions
            .iter()
            .chain(&ob.path_conds)
            .chain([&ob.assertion])
    });
    declare_terms(&mut header, symbols, terms);
    let mut checks = Vec::with_capacity(obs.len());
    for ob in obs {
        let mut check = String::new();
        assert_counterexample(&mut check, ob);
        checks.push(check);
    }
    static PROVEN: std::sync::LazyLock<ProvenChecks> = std::sync::LazyLock::new(Default::default);
    PROVEN.check(&header, checks, |pending| {
        z3_pool::query_z3_batch_statuses(&header, pending).ok()
    })
}

// Only the internally generated push/pop scopes here are independent.
// Keep the full declaration context in the key, even for an unchanged assertion.
type CheckKey = ([u8; 32], [u8; 32]);

#[derive(Default)]
struct ProvenChecks(std::sync::RwLock<std::collections::HashSet<CheckKey>>);

impl ProvenChecks {
    fn check(
        &self,
        header: &str,
        checks: Vec<String>,
        solve: impl FnOnce(&[String]) -> Option<Vec<String>>,
    ) -> Option<Vec<String>> {
        use crate::sha256::sha256_bytes;
        const LIMIT: usize = 16384;
        let context = sha256_bytes(header.as_bytes());
        let mut statuses = vec![String::from("unsat"); checks.len()];
        let mut missing = Vec::new();
        let mut pending = Vec::new();
        {
            let known = self.0.read().ok()?;
            for (i, check) in checks.into_iter().enumerate() {
                let key = (context, sha256_bytes(check.as_bytes()));
                if !known.contains(&key) {
                    missing.push((i, key));
                    pending.push(check);
                }
            }
        }
        if pending.is_empty() {
            return Some(statuses);
        }
        let answers = solve(&pending)?;
        if answers.len() != missing.len() {
            return None;
        }
        let mut known = self.0.write().ok()?;
        for ((i, key), answer) in missing.into_iter().zip(answers) {
            if answer == "unsat" {
                if known.len() >= LIMIT {
                    known.clear();
                }
                known.insert(key);
            }
            statuses[i] = answer;
        }
        Some(statuses)
    }
}

/// Loop inference can use the same local proofs as the final obligation check.
pub(super) fn all_obligations_unsat(symbols: &Symbols, obs: &[Obligation]) -> bool {
    let pending: Vec<_> = obs
        .iter()
        .filter(|ob| !octagon::proves(symbols, ob))
        .collect();
    match batch_precheck_obligations(symbols, &pending) {
        Some(statuses) if statuses.len() == pending.len() => statuses.iter().all(|s| s == "unsat"),
        _ => pending
            .iter()
            .all(|ob| matches!(check_obligation_with_z3(symbols, ob), Z3Outcome::Unsat)),
    }
}

pub(super) fn check_obligation_with_z3(symbols: &Symbols, ob: &Obligation) -> Z3Outcome {
    let mut script = String::new();
    script.push_str("(set-option :produce-models true)\n");
    script.push_str("(set-option :rlimit 5000000)\n");
    let terms = (ob.extra_assumptions.iter().chain(&ob.path_conds))
        .chain([&ob.assertion])
        .chain(ob.inspect_exprs.iter().map(|(_, term)| term));
    declare_terms(&mut script, symbols, terms);
    assert_counterexample(&mut script, ob);
    let check_at = script.len();
    script.push_str("(check-sat)\n");
    let gv_cmd = if !ob.inspect_exprs.is_empty() {
        let exprs: Vec<&str> = ob.inspect_exprs.iter().map(|(_, e)| e.as_str()).collect();
        Some(format!("(get-value ({}))\n", exprs.join(" ")))
    } else {
        None
    };

    let mut result = crate::verify::solver::query(&script, gv_cmd.as_deref());
    // Z3's default tactic can exhaust its budget on nested integer conditionals.
    // Retry the identical assertions and model request with the direct SMT tactic.
    if !symbols.floats && matches!(&result, Ok(reply) if reply.status == "unknown") {
        script.truncate(check_at);
        script.push_str("(check-sat-using smt)\n");
        result = crate::verify::solver::query(&script, gv_cmd.as_deref());
    }
    match result {
        Ok(reply) => match reply.status.as_str() {
            "unsat" => Z3Outcome::Unsat,
            "sat" => {
                let vals = parse_z3_get_value(&reply.model_raw, &ob.inspect_exprs);
                Z3Outcome::Sat(vals)
            }
            "unknown" if !reply.model_raw.is_empty() => {
                let reason = reply.model_raw;
                let limited =
                    reason.contains("timeout") || reason.contains("max. resource limit exceeded");
                if limited && script.lines().any(nonlinear_product) {
                    Z3Outcome::Unknown(format!("nonlinear_solver_timeout: {reason}"))
                } else {
                    Z3Outcome::Unknown(reason)
                }
            }
            other => Z3Outcome::Unknown(other.to_string()),
        },
        Err(e) => Z3Outcome::Unknown(e),
    }
}

// Inspect only exhausted queries. Constant scaling is linear.
fn nonlinear_product(line: &str) -> bool {
    let mut pending = vec![line];
    while let Some(term) = pending.pop() {
        if !term.contains("(* ") {
            continue;
        }
        let Some(inner) = term.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
            continue;
        };
        let args = stmt::split_smt_args(inner);
        if let ["*", left, right] = args.as_slice() {
            if left.parse::<i128>().is_err() && right.parse::<i128>().is_err() {
                return true;
            }
        }
        pending.extend(args);
    }
    false
}

pub(super) fn parse_z3_get_value(
    raw: &str,
    inspect: &[(String, String)],
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    // Parse top-level `( (expr val) (expr val) ... )`
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);

    let mut pairs = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(st) = start {
                        pairs.push(&inner[st + 1..i]);
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }

    for (idx, pair) in pairs.iter().enumerate() {
        if let Some((label, expr_smt)) = inspect.get(idx) {
            let val_raw = pair
                .trim()
                .strip_prefix(expr_smt.as_str())
                .unwrap_or(pair)
                .trim();
            // Clean negative numbers like `(- 5)` -> `-5`
            let cleaned = if let Some(neg) = val_raw
                .strip_prefix("(- ")
                .and_then(|s| s.strip_suffix(')'))
            {
                format!("-{}", neg.trim())
            } else {
                val_raw.to_string()
            };
            map.insert(label.clone(), cleaned);
        }
    }
    map
}
