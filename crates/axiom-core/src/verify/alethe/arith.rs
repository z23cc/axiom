//! Exact linear integer arithmetic. Any overflow rejects the proof.
use super::int::Int;
use super::sexp::Sexp;
use super::term::{Node, Op, Sort, Term, Terms};
use std::collections::{BTreeMap, HashMap};

fn gcd(a: i128, b: i128) -> Result<i128, String> {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.try_into().map_err(|_| "arithmetic overflow".into())
}

/// An integer-valued sum `constant + Σ coefficient · atom`. No stored
/// coefficient is zero, so equal sums have equal representations.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Linear {
    atoms: BTreeMap<Term, Int>,
    constant: Int,
}

impl Linear {
    fn add_scaled(&mut self, other: &Linear, k: &Int) -> Result<(), String> {
        self.constant = self.constant.add(&other.constant.mul(k)?)?;
        for (atom, coefficient) in &other.atoms {
            let scaled = coefficient.mul(k)?;
            let new = match self.atoms.get(atom) {
                Some(old) => old.add(&scaled)?,
                None => scaled,
            };
            if new.is_zero() {
                self.atoms.remove(atom);
            } else {
                self.atoms.insert(*atom, new);
            }
        }
        Ok(())
    }

    /// `self >= 0` over the integers, rounded to the tightest constant.
    fn tighten(&mut self) -> Result<(), String> {
        let mut g = 0;
        for coefficient in self.atoms.values() {
            g = gcd(g, coefficient.to_i128()?)?;
        }
        if g > 1 {
            let quotient = self.constant.to_i128()?.div_euclid(g);
            self.constant = Int::from(quotient).mul(&Int::from(g))?;
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq)]
enum Value {
    Bool(bool),
    Int(Int),
}

/// Caches keep the cost linear in the shared size of a term.
#[derive(Default)]
pub(super) struct Arith {
    sums: HashMap<Term, Linear>,
    values: HashMap<Term, Value>,
}

/// Parses an Alethe rational argument into a numerator and positive denominator.
fn multiplier(s: &Sexp) -> Result<(i128, i128), String> {
    let malformed = || format!("malformed multiplier {s:?}");
    let Sexp::Number(token) = s else {
        return Err(malformed());
    };
    let (n, d) = token.split_once('/').unwrap_or((token, "1"));
    match (n.parse(), d.parse()) {
        (Ok(n), Ok(d)) if d > 0 => Ok((n, d)),
        _ => Err(malformed()),
    }
}

impl Arith {
    fn sum(&mut self, terms: &Terms, t: Term) -> Result<Linear, String> {
        if let Some(sum) = self.sums.get(&t) {
            return Ok(sum.clone());
        }
        if terms.sort(t) != Sort::Int {
            return Err("expected an integer term".into());
        }
        let mut out = Linear::default();
        match terms.node(t) {
            Node::Int(n) => out.constant = n.clone(),
            Node::App(Op::Add, args) => {
                for a in args {
                    out.add_scaled(&self.sum(terms, *a)?, &Int::from(1))?;
                }
            }
            Node::App(Op::Sub, args) => {
                for (i, a) in args.iter().enumerate() {
                    let k = if i == 0 && args.len() > 1 { 1 } else { -1 };
                    out.add_scaled(&self.sum(terms, *a)?, &Int::from(k))?;
                }
            }
            Node::App(Op::Mul, args) => {
                out.constant = Int::from(1);
                for a in args {
                    let factor = self.sum(terms, *a)?;
                    let (sum, k) = if factor.atoms.is_empty() {
                        (out, factor.constant)
                    } else if out.atoms.is_empty() {
                        (factor, out.constant)
                    } else {
                        return Err("nonlinear multiplication".into());
                    };
                    out = Linear::default();
                    out.add_scaled(&sum, &k)?;
                }
            }
            _ => {
                out.atoms.insert(t, Int::from(1));
            }
        }
        self.sums.insert(t, out.clone());
        Ok(out)
    }

    fn difference(&mut self, terms: &Terms, a: Term, b: Term) -> Result<Linear, String> {
        let mut out = self.sum(terms, a)?;
        out.add_scaled(&self.sum(terms, b)?, &Int::from(-1))?;
        Ok(out)
    }

    /// Both sides are the same linear sum.
    pub fn equal(&mut self, terms: &Terms, a: Term, b: Term) -> Result<(), String> {
        if self.sum(terms, a)? != self.sum(terms, b)? {
            return Err("the two sums differ".into());
        }
        Ok(())
    }

    /// Checks that the negated literals of `clause`, scaled by the multipliers
    /// in `args` and added up, give a constant contradiction such as `-1 >= 0`.
    pub(crate) fn farkas(
        &mut self,
        terms: &Terms,
        clause: &[Term],
        args: &[Sexp],
    ) -> Result<(), String> {
        if clause.len() != args.len() {
            return Err("expected one multiplier per literal".into());
        }
        let args = args.iter().map(multiplier).collect::<Result<Vec<_>, _>>()?;
        // A common positive factor preserves the contradiction, so clear the
        // denominators instead of computing with fractions.
        let mut scale: i128 = 1;
        for (_, d) in &args {
            scale = scale
                .checked_mul(d / gcd(scale, *d)?)
                .ok_or("arithmetic overflow")?;
        }
        let mut total = Linear::default();
        let mut only_equalities = true;
        for (literal, (n, d)) in clause.iter().zip(args) {
            let k = Int::from(n).mul(&Int::from(scale / d))?;
            // A clause literal `(not φ)` contributes φ, a literal φ its negation.
            let (negate, atom) = terms.literal(*literal);
            let Node::App(op, sides) = terms.node(atom) else {
                return Err("expected an arithmetic relation".into());
            };
            let [a, b] = sides[..] else {
                return Err("expected a binary relation".into());
            };
            // Integers turn a strict `s > 0` into `s - 1 >= 0`.
            let (left, right, strict) = match (op, negate) {
                (Op::Eq, false) => {
                    let row = self.difference(terms, a, b)?;
                    total.add_scaled(&row, &k)?;
                    continue;
                }
                (Op::Ge, false) | (Op::Lt, true) => (a, b, false),
                (Op::Le, false) | (Op::Gt, true) => (b, a, false),
                (Op::Gt, false) | (Op::Le, true) => (a, b, true),
                (Op::Lt, false) | (Op::Ge, true) => (b, a, true),
                _ => return Err("a literal does not negate to a linear constraint".into()),
            };
            let mut row = self.difference(terms, left, right)?;
            if strict {
                row.constant = row.constant.add(&Int::from(-1))?;
            }
            row.tighten()?;
            if k.is_negative() {
                return Err("negative multiplier for an inequality".into());
            }
            only_equalities &= k.is_zero();
            total.add_scaled(&row, &k)?;
        }
        let contradiction =
            total.constant.is_negative() || (only_equalities && !total.constant.is_zero());
        if !total.atoms.is_empty() || !contradiction {
            return Err("the scaled literals do not add up to a contradiction".into());
        }
        Ok(())
    }

    fn value(&mut self, terms: &Terms, t: Term) -> Result<Value, String> {
        if let Some(v) = self.values.get(&t) {
            return Ok(v.clone());
        }
        let value = match terms.node(t) {
            Node::Bool(b) => Value::Bool(*b),
            Node::Int(n) => Value::Int(n.clone()),
            Node::Var(name) => return Err(format!("'{name}' is not a constant")),
            Node::App(op, args) => {
                let args = args
                    .iter()
                    .map(|a| self.value(terms, *a))
                    .collect::<Result<Vec<_>, _>>()?;
                let is_true = |v: &Value| *v == Value::Bool(true);
                match (op, &args[..]) {
                    (Op::Ite, [c, a, b]) => {
                        if is_true(c) {
                            a.clone()
                        } else {
                            b.clone()
                        }
                    }
                    (Op::Not, [a]) => Value::Bool(!is_true(a)),
                    (Op::And, _) => Value::Bool(args.iter().all(is_true)),
                    (Op::Or, _) => Value::Bool(args.iter().any(is_true)),
                    (Op::Implies, [a, b]) => Value::Bool(!is_true(a) || is_true(b)),
                    (Op::Eq, [a, b]) => Value::Bool(a == b),
                    (Op::Lt, [Value::Int(a), Value::Int(b)]) => Value::Bool(a < b),
                    (Op::Le, [Value::Int(a), Value::Int(b)]) => Value::Bool(a <= b),
                    (Op::Ge, [Value::Int(a), Value::Int(b)]) => Value::Bool(a >= b),
                    (Op::Gt, [Value::Int(a), Value::Int(b)]) => Value::Bool(a > b),
                    (Op::Add | Op::Sub | Op::Mul, _) => {
                        let mut total = Int::from(i128::from(*op == Op::Mul));
                        for (i, a) in args.iter().enumerate() {
                            let Value::Int(a) = a else {
                                return Err("expected integer constants".into());
                            };
                            total = match op {
                                Op::Mul => total.mul(a)?,
                                Op::Sub if i > 0 || args.len() == 1 => {
                                    total.add(&a.mul(&Int::from(-1))?)?
                                }
                                _ => total.add(a)?,
                            };
                        }
                        Value::Int(total)
                    }
                    // SMT-LIB leaves division by zero unspecified and otherwise
                    // makes the remainder nonnegative.
                    (Op::Div | Op::Mod, [Value::Int(a), Value::Int(b)]) => {
                        let (a, b) = (a.to_i128()?, b.to_i128()?);
                        let result = if *op == Op::Div {
                            a.checked_div_euclid(b)
                        } else {
                            a.checked_rem_euclid(b)
                        };
                        Value::Int(Int::from(result.ok_or("cannot divide these constants")?))
                    }
                    _ => return Err(format!("cannot evaluate {op:?}")),
                }
            }
        };
        self.values.insert(t, value.clone());
        Ok(value)
    }

    /// `a` is a constant expression and `b` is the literal for its value.
    pub(crate) fn evaluates_to(&mut self, terms: &Terms, a: Term, b: Term) -> Result<(), String> {
        let literal = match terms.node(b) {
            Node::Bool(b) => Value::Bool(*b),
            Node::Int(n) => Value::Int(n.clone()),
            _ => return Err("the right side is not a literal".into()),
        };
        if self.value(terms, a)? != literal {
            return Err("the constant has a different value".into());
        }
        Ok(())
    }
}

pub(super) fn nonzero(terms: &Terms, t: Term) -> Result<Int, String> {
    match terms.node(t) {
        Node::Int(n) if !n.is_zero() => Ok(n.clone()),
        _ => Err("expected a nonzero integer literal".into()),
    }
}
