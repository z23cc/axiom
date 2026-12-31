//! Validate pure u64 rewrites under Axiom's left-to-right evaluation order.
//! A fault has no observable result bits. Conversely, equality of the low 64
//! bits alone cannot justify discarding a check or swapping two faults.
use super::{BinOp, Expr, run_z3_unsat};
use std::collections::HashMap;
use std::fmt::Write;

const OK: &str = "#b00";
const OVERFLOW: &str = "#b01";
const UNDERFLOW: &str = "#b10";
const DIV_ZERO: &str = "#b11";

struct Encoder<'a> {
    script: String,
    vars: HashMap<&'a str, usize>,
    next: usize,
    fault: String,
}

impl<'a> Encoder<'a> {
    fn trap_if(&mut self, id: usize, cond: String, code: &str) {
        let prev = &self.fault;
        writeln!(
            self.script,
            "(define-fun f{id} () (_ BitVec 2) (ite (and (= {prev} {OK}) {cond}) {code} {prev}))"
        )
        .unwrap();
        self.fault = format!("f{id}");
    }

    fn term(&mut self, e: &'a Expr) -> Option<String> {
        use BinOp::*;
        let (op, lhs, rhs) = match e {
            Expr::IntLit(n, _) => return Some(format!("(_ bv{} 64)", u64::try_from(*n).ok()?)),
            Expr::Var(name, _) => {
                // Do not emit source names as SMT symbols. Identical rewrites
                // across functions can then share the existing proof cache.
                let next = self.vars.len();
                let id = self.vars.entry(name).or_insert_with(|| {
                    writeln!(self.script, "(declare-const x{next} (_ BitVec 64))").unwrap();
                    next
                });
                return Some(format!("x{id}"));
            }
            Expr::Binary { op, lhs, rhs, .. } => (*op, lhs.as_ref(), rhs.as_ref()),
            _ => return None,
        };
        let a = self.term(lhs)?;
        let b = self.term(rhs)?;
        let sym = match op {
            Add => "bvadd",
            Sub => "bvsub",
            Mul => "bvmul",
            Div => "bvudiv",
            Mod => "bvurem",
            BitAnd => "bvand",
            BitOr => "bvor",
            BitXor => "bvxor",
            Shl => "bvshl",
            Shr => "bvlshr",
            _ => return None,
        };
        let b = if matches!(op, Shl | Shr) {
            format!("(bvand {b} (_ bv63 64))")
        } else {
            b
        };
        let id = self.next;
        self.next += 1;
        let value = format!("v{id}");
        writeln!(
            self.script,
            "(define-fun {value} () (_ BitVec 64) ({sym} {a} {b}))"
        )
        .unwrap();
        match op {
            Add => self.trap_if(id, format!("(bvult {value} {a})"), OVERFLOW),
            Sub => self.trap_if(id, format!("(bvult {a} {b})"), UNDERFLOW),
            Div | Mod => self.trap_if(id, format!("(= {b} (_ bv0 64))"), DIV_ZERO),
            Mul => {
                // A constant multiplier needs only a bound comparison. For
                // two variables, inspect the high half of the full product.
                let scalar = match (lhs, rhs) {
                    (Expr::IntLit(n, _), _) => Some((*n as u64, &b)),
                    (_, Expr::IntLit(n, _)) => Some((*n as u64, &a)),
                    _ => None,
                };
                match scalar {
                    Some((0 | 1, _)) => {}
                    Some((n, operand)) => {
                        let limit = u64::MAX / n;
                        self.trap_if(id, format!("(bvugt {operand} (_ bv{limit} 64))"), OVERFLOW);
                    }
                    None => {
                        let wide =
                            format!("(bvmul ((_ zero_extend 64) {a}) ((_ zero_extend 64) {b}))");
                        let mismatch = format!("(distinct {wide} ((_ zero_extend 64) {value}))");
                        self.trap_if(id, mismatch, OVERFLOW);
                    }
                }
            }
            _ => {}
        }
        Some(value)
    }
}

pub(super) fn equivalent(before: &Expr, after: &Expr) -> bool {
    let mut encoder = Encoder {
        script: "(set-option :rlimit 100000)\n(set-logic QF_BV)\n".into(),
        vars: HashMap::new(),
        next: 0,
        fault: OK.into(),
    };
    let Some(a) = encoder.term(before) else {
        return false;
    };
    let first = std::mem::replace(&mut encoder.fault, OK.into());
    let Some(b) = encoder.term(after) else {
        return false;
    };
    let second = encoder.fault;
    writeln!(encoder.script,
        "(assert (or (distinct {first} {second}) (and (= {first} {OK}) (distinct {a} {b}))))\n(check-sat)"
    ).unwrap();
    run_z3_unsat(&encoder.script)
}

#[cfg(test)]
mod tests {
    use super::equivalent;
    use crate::parser::parse_expr_str;

    #[test]
    fn validator_rejects_equal_bits_with_different_faults() {
        for (before, after) in [
            ("(x + 1) - 1", "x"),
            ("x * 2", "x << 1"),
            ("(x / y) * 0", "0"),
            ("(x - 1) + (1 / x)", "(1 / x) + (x - 1)"),
            ("(x * y) & 0", "0"),
        ] {
            let a = parse_expr_str(before).unwrap();
            let b = parse_expr_str(after).unwrap();
            assert!(!equivalent(&a, &b), "{before} -> {after}");
        }
    }
}
