//! Exact QF_BV lowering for word operations in Tier 1 counterexample queries.
//! Translate the existing symbolic path, including its assumptions and shared
//! definitions. Unsupported terms leave the entire original query to Z3.

use super::{
    Obligation, Symbols, TWO_64, Z3Outcome, i64_domain, stmt::split_smt_args, u64_domain, z3,
    z3_pool,
};
use std::collections::HashMap;
use std::fmt::Write;

// Every integer expression denotes a signed mathematical value. Unsigned
// inputs get a leading zero. Only explicit modular operations discard bits.
#[derive(Clone)]
struct Int {
    term: String,
    width: u32,
}

impl Int {
    fn resize(&self, width: u32) -> String {
        use std::cmp::Ordering::*;
        match width.cmp(&self.width) {
            Less => format!("((_ extract {} 0) {})", width - 1, self.term),
            Equal => self.term.clone(),
            Greater => format!("((_ sign_extend {}) {})", width - self.width, self.term),
        }
    }

    fn unsigned(bits: &str, width: u32) -> Self {
        Self {
            term: format!("((_ zero_extend 1) {bits})"),
            width: width + 1,
        }
    }
}

fn parts(term: &str) -> Option<Vec<&str>> {
    Some(split_smt_args(term.strip_prefix('(')?.strip_suffix(')')?))
}

#[derive(Default)]
struct Encoder<'a> {
    // Keep the defining term for expressions named by Symbols::short.
    ints: HashMap<&'a str, (Int, Option<&'a str>)>,
    bools: HashMap<&'a str, String>,
}

impl Encoder<'_> {
    // Recognize only the two exact encodings of 1u64 << k. An unmasked
    // bvshl, or a different base, could yield zero or a non-power of two.
    fn power_exponent(&self, divisor: &str) -> Option<Int> {
        let term = self
            .ints
            .get(divisor)
            .and_then(|(_, def)| *def)
            .unwrap_or(divisor);
        let ["mod", value, TWO_64] = *parts(term)?.as_slice() else {
            return None;
        };
        match parts(value)?.as_slice() {
            ["*", "1", factor] => {
                let factor = factor.parse::<u64>().ok()?;
                factor.is_power_of_two().then(|| Int {
                    term: format!("(_ bv{} 7)", factor.trailing_zeros()),
                    width: 7,
                })
            }
            ["bv2int", bits] => {
                let ["bvshl", "((_ int2bv 64) 1)", count] = *parts(bits)?.as_slice() else {
                    return None;
                };
                let ["(_ int2bv 64)", masked] = *parts(count)?.as_slice() else {
                    return None;
                };
                if !matches!(parts(masked)?.as_slice(), ["mod", _, "64"]) {
                    return None;
                }
                self.int(masked)
            }
            _ => None,
        }
    }

    fn int(&self, term: &str) -> Option<Int> {
        if let Some((x, _)) = self.ints.get(term) {
            return Some(x.clone());
        }
        if let Ok(n) = term.parse::<u128>() {
            let width = (129 - n.leading_zeros()).max(65);
            return Some(Int {
                term: format!("(_ bv{n} {width})"),
                width,
            });
        }
        match parts(term)?.as_slice() {
            ["ite", cond, yes, no] => {
                let (yes, no) = (self.int(yes)?, self.int(no)?);
                let width = yes.width.max(no.width);
                Some(Int {
                    term: format!(
                        "(ite {} {} {})",
                        self.predicate(cond)?,
                        yes.resize(width),
                        no.resize(width)
                    ),
                    width,
                })
            }
            ["bv2int", expr] => {
                let args = parts(expr)?;
                let [
                    op @ ("bvand" | "bvor" | "bvxor" | "bvshl" | "bvlshr" | "bvashr"),
                    a,
                    b,
                ] = args.as_slice()
                else {
                    return None;
                };
                let operand = |s: &str| {
                    let args = parts(s)?;
                    let ["(_ int2bv 64)", x] = args.as_slice() else {
                        return None;
                    };
                    Some(self.int(x)?.resize(64))
                };
                Some(Int::unsigned(
                    &format!("({op} {} {})", operand(a)?, operand(b)?),
                    64,
                ))
            }
            [op @ ("mod" | "div"), x, k] if k.starts_with('(') || self.ints.contains_key(k) => {
                let exponent = self.power_exponent(k)?;
                let x = self.int(x)?;
                if *op == "div" {
                    // SMT div floors for positive divisors. Keep the sign of x and
                    // all six shift bits even if x itself is a narrow remainder.
                    let width = x.width.max(exponent.width);
                    return Some(Int {
                        term: format!("(bvashr {} {})", x.resize(width), exponent.resize(width)),
                        width,
                    });
                }
                // A divisor of 2^64 gives the same Euclidean remainder
                // before and after taking the low word, even for negative x.
                let power = format!("(bvshl (_ bv1 64) {})", exponent.resize(64));
                let mask = format!("(bvsub {power} (_ bv1 64))");
                let word = x.resize(64);
                Some(Int::unsigned(&format!("(bvand {word} {mask})"), 64))
            }
            [op @ ("mod" | "div"), x, k] => {
                let k = k.parse::<u128>().ok()?;
                if !k.is_power_of_two() {
                    return None;
                }
                let x = self.int(x)?;
                let n = k.trailing_zeros();
                // SMT div by 2^n floors, even for negative dividends.
                if *op == "div" {
                    let width = x.width;
                    // A larger shift has the same sign fill. Encoding n directly
                    // in a narrow operand (e.g. 4 in two bits) can wrap it to 0.
                    let shift = n.min(width);
                    Some(Int {
                        term: format!("(bvashr {} (_ bv{shift} {width}))", x.term),
                        width,
                    })
                } else if n == 0 {
                    self.int("0")
                } else {
                    Some(Int::unsigned(&x.resize(n), n))
                }
            }
            ["-", a] => {
                let a = self.int(a)?;
                let width = a.width + 1;
                Some(Int {
                    term: format!("(bvneg {})", a.resize(width)),
                    width,
                })
            }
            [op @ ("+" | "-" | "*"), a, b] => {
                let (a, b) = (self.int(a)?, self.int(b)?);
                let (op, width) = match *op {
                    "+" => ("bvadd", a.width.max(b.width) + 1),
                    "-" => ("bvsub", a.width.max(b.width) + 1),
                    _ => ("bvmul", a.width.checked_add(b.width)?),
                };
                if width > 256 {
                    return None;
                }
                Some(Int {
                    term: format!("({op} {} {})", a.resize(width), b.resize(width)),
                    width,
                })
            }
            _ => None,
        }
    }

    fn predicate(&self, term: &str) -> Option<String> {
        if matches!(term, "true" | "false") {
            return Some(term.into());
        }
        if let Some(name) = self.bools.get(term) {
            return Some(name.clone());
        }
        match parts(term)?.as_slice() {
            ["not", x] => Some(format!("(not {})", self.predicate(x)?)),
            ["ite", cond, yes, no] => Some(format!(
                "(ite {} {} {})",
                self.predicate(cond)?,
                self.predicate(yes)?,
                self.predicate(no)?
            )),
            [op @ ("and" | "or" | "=>"), a, b] => Some(format!(
                "({op} {} {})",
                self.predicate(a)?,
                self.predicate(b)?
            )),
            [op, a, b] => {
                let cmp = match *op {
                    "=" => "=",
                    "<" => "bvslt",
                    ">" => "bvsgt",
                    "<=" => "bvsle",
                    ">=" => "bvsge",
                    _ => return None,
                };
                let (a, b) = (self.int(a)?, self.int(b)?);
                let width = a.width.max(b.width);
                Some(format!("({cmp} {} {})", a.resize(width), b.resize(width)))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Input {
    Signed,
    Unsigned,
    Bool,
}

impl Input {
    fn display(self, raw: &str) -> Option<String> {
        if matches!(self, Self::Bool) {
            return matches!(raw, "true" | "false").then(|| raw.to_owned());
        }
        let word = u64::from_str_radix(raw.strip_prefix("#x")?, 16).ok()?;
        Some(if matches!(self, Self::Signed) {
            (word as i64).to_string()
        } else {
            word.to_string()
        })
    }
}

struct Query {
    script: String,
    inputs: HashMap<String, (String, Input)>,
}

impl Query {
    fn encode(symbols: &Symbols, assumptions: &[String], ob: Option<&Obligation>) -> Option<Self> {
        let path = ob.map_or(&[][..], |o| o.path_conds.as_slice());
        let goal = ob.map(|o| &o.assertion);
        let terms = assumptions.iter().chain(path).chain(goal);
        let word_op = |s: &String| s.contains("(bv2int ") || s.contains(TWO_64);
        let direct = terms.clone().any(word_op);
        if !direct && symbols.by_term.is_empty() {
            return None;
        }
        // Even an input unused by the formula can occur in get-value.
        let inspect = ob
            .into_iter()
            .flat_map(|o| o.inspect_exprs.iter().map(|(_, term)| term));
        let reached = symbols.reached_by(terms.chain(inspect));
        if !direct
            && !reached
                .iter()
                .filter_map(|&i| symbols.list[i].term.as_ref())
                .any(word_op)
        {
            return None;
        }
        let mut script = String::from(
            "(set-logic QF_BV)\n(set-option :produce-models true)\n(set-option :rlimit 5000000)\n",
        );
        let mut enc = Encoder::default();
        let mut inputs = HashMap::new();
        for i in reached {
            let symbol = &symbols.list[i];
            let name = &symbol.name;
            let id = format!("v{i}");
            match (symbol.sort, symbol.term.as_deref()) {
                ("Int", None) => {
                    // A bounded input needs a domain in the actual premises.
                    // An Int declaration alone could be an unbounded measure.
                    let (kind, value) = if assumptions.contains(&u64_domain(name)) {
                        (Input::Unsigned, Int::unsigned(&id, 64))
                    } else if assumptions.contains(&i64_domain(name)) {
                        (
                            Input::Signed,
                            Int {
                                term: id.clone(),
                                width: 64,
                            },
                        )
                    } else {
                        return None;
                    };
                    writeln!(script, "(declare-const {id} (_ BitVec 64))").ok()?;
                    enc.ints.insert(name, (value, None));
                    inputs.insert(name.clone(), (id, kind));
                }
                ("Int", Some(term)) => {
                    let Int { term, width } = enc.int(term)?;
                    writeln!(script, "(define-fun {id} () (_ BitVec {width}) {term})").ok()?;
                    enc.ints
                        .insert(name, (Int { term: id, width }, symbol.term.as_deref()));
                }
                ("Bool", term) => {
                    if let Some(body) = term {
                        writeln!(script, "(define-fun {id} () Bool {})", enc.predicate(body)?)
                            .ok()?;
                    } else {
                        writeln!(script, "(declare-const {id} Bool)").ok()?;
                        inputs.insert(name.clone(), (id.clone(), Input::Bool));
                    }
                    enc.bools.insert(name, id);
                }
                _ => return None,
            }
        }
        for a in assumptions.iter().chain(path) {
            writeln!(script, "(assert {})", enc.predicate(a)?).ok()?;
        }
        if let Some(goal) = goal {
            writeln!(script, "(assert (not {}))", enc.predicate(goal)?).ok()?;
        }
        script.push_str("(check-sat)\n");
        Some(Self { script, inputs })
    }
}

pub(super) fn entry(symbols: &Symbols, assumptions: &[String]) -> Option<z3_pool::Z3Reply> {
    let query = Query::encode(symbols, assumptions, None)?;
    let reply = crate::verify::solver::query(&query.script, None).ok()?;
    matches!(reply.status.as_str(), "sat" | "unsat").then_some(reply)
}

pub(super) fn check(symbols: &Symbols, ob: &Obligation) -> Option<Z3Outcome> {
    let query = Query::encode(symbols, &ob.extra_assumptions, Some(ob))?;
    let inspect: Vec<_> = ob
        .inspect_exprs
        .iter()
        .map(|(label, term)| Some((label.clone(), query.inputs.get(term)?.0.clone())))
        .collect::<Option<_>>()?;
    let get = (!inspect.is_empty()).then(|| {
        let names: Vec<_> = inspect.iter().map(|(_, id)| id.as_str()).collect();
        format!("(get-value ({}))\n", names.join(" "))
    });
    let reply = crate::verify::solver::query(&query.script, get.as_deref()).ok()?;
    match reply.status.as_str() {
        "unsat" => Some(Z3Outcome::Unsat),
        "sat" => {
            let mut values = z3::parse_z3_get_value(&reply.model_raw, &inspect);
            for (label, term) in &ob.inspect_exprs {
                let value = values.get_mut(label)?;
                *value = query.inputs.get(term)?.1.display(value)?;
            }
            Some(Z3Outcome::Sat(values))
        }
        _ => None,
    }
}
