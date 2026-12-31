//! Symbolic ICE teacher for the normalized prefix count over unbounded naturals.

use super::learner::Sample;
use crate::z3_pool;
use std::fmt::Write;

const SYSTEM: &str = "
(set-logic QF_LIA)
(declare-const i Int)
(declare-const c Int)
(declare-const a Int)
(assert (and (>= i 0) (>= c 0) (>= a 0)))
(define-fun observe ((j Int) (b Int)) Int
    (+ (ite (< j c) 1 0) (ite (= b j) 2 0)
       (ite (= b c) 4 0) (ite (= b 0) 8 0)))
(define-fun v () Int (observe i a))
(define-fun v_next () Int (observe (+ i 1) (+ a (ite (< i c) 1 0))))
";

fn observations(model: &str) -> Option<(u8, u8)> {
    let (current, rest) = model.strip_prefix("((v ")?.split_once(')')?;
    let next = rest
        .trim_start()
        .strip_prefix("(v_next ")?
        .strip_suffix("))")?;
    let parse = |s: &str| s.parse::<u8>().ok().filter(|&v| v < 16);
    Some((parse(current)?, parse(next)?))
}

/// Only three unsatisfiable counterexample queries certify the mask.
pub(super) fn check(mask: u16) -> Option<Result<(), Sample>> {
    let mut accepted = String::from("(or false");
    for v in 0..16 {
        if mask & (1 << v) != 0 {
            write!(accepted, " (= x {v})").unwrap();
        }
    }
    accepted.push(')');
    let base = format!("{SYSTEM}(define-fun accepts ((x Int)) Bool {accepted})\n");

    type Witness = fn(u8, u8) -> Sample;
    let checks: [(&str, Witness); 3] = [
        ("(and (= i 0) (= a 0) (not (accepts v)))", |v, _| {
            Sample::Positive(v)
        }),
        ("(and (accepts v) (not (accepts v_next)))", Sample::Implies),
        // Every prefix may be the last, including one strictly before c.
        ("(and (accepts v) (not (= a (ite (< i c) i c))))", |v, _| {
            Sample::Negative(v)
        }),
    ];
    for (violation, witness) in checks {
        let script = format!("{base}(assert {violation})\n(check-sat)\n");
        let reply = z3_pool::query_z3(&script, Some("(get-value (v v_next))")).ok()?;
        match reply.status.as_str() {
            "unsat" => continue,
            "sat" => {
                let (v, next) = observations(&reply.model_raw)?;
                return Some(Err(witness(v, next)));
            }
            _ => return None,
        }
    }
    Some(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Feasible observations of a = min(i, c), including both zero cases.
    const IDEAL: u16 = (1 << 3) | (1 << 4) | (1 << 6) | (1 << 11) | (1 << 12) | (1 << 14);

    #[test]
    fn entry_precedes_induction_and_covers_both_thresholds() {
        for initial in [11, 14] {
            let mask = u16::MAX ^ (1 << initial);
            assert!(matches!(check(mask), Some(Err(Sample::Positive(v))) if v == initial));
        }
    }

    #[test]
    fn induction_returns_the_missing_successor_before_exit() {
        // At i = c > 0, the next count stays at c while i advances.
        let mask = u16::MAX ^ (1 << 4);
        assert!(matches!(check(mask), Some(Err(Sample::Implies(6, 4)))));
        // At i = c = 0, the successor still has a = 0.
        assert!(matches!(
            check(IDEAL ^ (1 << 12)),
            Some(Err(Sample::Implies(14, 12)))
        ));
    }

    #[test]
    fn exit_rejects_an_unsafe_state_and_accepts_the_exact_count() {
        let Some(Err(Sample::Negative(v))) = check(u16::MAX) else {
            panic!("expected an exit counterexample");
        };
        assert_eq!(IDEAL & (1 << v), 0);
        assert!(matches!(check(IDEAL), Some(Ok(()))));
    }

    #[test]
    fn incomplete_or_out_of_range_models_are_inconclusive() {
        for model in ["", "((v 1))", "((v 16) (v_next 2))", "((v 3) (v_next 16))"] {
            assert_eq!(observations(model), None);
        }
    }
}
