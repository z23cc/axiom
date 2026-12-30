//! A one-sided fast path over the exact integer terms sent to Z3.
//! Only a complete translation can witness entry satisfiability. When proving
//! a goal we may weaken the premises, but must prove every part of the goal.

use super::{stmt::split_smt_args, Obligation, Symbols};

// Bound cubic work. Large contexts and long generated expressions go to Z3.
const MAX_SYMBOLS: usize = 16;
const MAX_TERM: usize = 1024;

pub(super) fn entry_sat(symbols: &Symbols, assumptions: &[String]) -> bool {
    let Some(mut dbm) = Matrix::new(symbols) else {
        return false;
    };
    assumptions.iter().all(|a| dbm.assume(symbols, a)) && dbm.close() == Some(true)
}

pub(super) fn proves(symbols: &Symbols, ob: &Obligation) -> bool {
    let Some(mut dbm) = Matrix::new(symbols) else {
        return false;
    };
    for a in ob.extra_assumptions.iter().chain(&ob.path_conds) {
        dbm.assume(symbols, a);
    }
    match dbm.close() {
        None => false,
        Some(false) => true, // even the weaker path is unreachable
        Some(true) => conjuncts(symbols, &ob.assertion, false, &mut |fact| dbm.entails(fact)),
    }
}

// Node 2i denotes x_i, node 2i+1 denotes -x_i. The complementary node is i ^ 1.
// A bound means value(i) - value(j) <= c.
#[derive(Clone, Copy)]
struct Bound {
    i: usize,
    j: usize,
    c: i128,
}

enum Fact {
    Le(Bound),
    Eq(Bound, Bound),
    Ne(Bound, Bound),
}

fn parts(term: &str) -> Option<Vec<&str>> {
    Some(split_smt_args(term.strip_prefix('(')?.strip_suffix(')')?))
}

// Visit positive conjunctions only. In particular, neither a disjunction nor
// a negated conjunction can donate one of its operands as an assumption.
fn conjuncts(
    symbols: &Symbols,
    term: &str,
    negated: bool,
    visit: &mut impl FnMut(Fact) -> bool,
) -> bool {
    if term.len() > MAX_TERM {
        return false;
    }
    if matches!(term, "true" | "false") {
        let truth = (term == "true") ^ negated;
        return truth || visit(Fact::Le(Bound { i: 0, j: 0, c: -1 }));
    }
    let Some(args) = parts(term) else {
        return false;
    };
    match args.as_slice() {
        ["not", x] => conjuncts(symbols, x, !negated, visit),
        ["and", a, b] if !negated => {
            // Visit both even when one premise is outside the fragment.
            conjuncts(symbols, a, false, visit) & conjuncts(symbols, b, false, visit)
        }
        [op, a, b] => comparison(symbols, op, a, b, negated).is_some_and(visit),
        _ => false,
    }
}

#[derive(Default)]
struct Linear {
    nodes: Vec<usize>,
    constant: i128,
}

impl Linear {
    fn add(&mut self, symbols: &Symbols, term: &str, negative: bool) -> Option<()> {
        if let Ok(n) = term.parse::<i128>() {
            self.constant = if negative {
                self.constant.checked_sub(n)?
            } else {
                self.constant.checked_add(n)?
            };
            return Some(());
        }
        if let Some(&idx) = symbols.by_name.get(term) {
            let sym = &symbols.list[idx];
            // A define-fun abbreviation must never become a free input.
            if sym.sort != "Int" || sym.term.is_some() || self.nodes.len() == 2 {
                return None;
            }
            self.nodes.push(2 * idx + usize::from(negative));
            return Some(());
        }
        match parts(term)?.as_slice() {
            ["-", x] => self.add(symbols, x, !negative),
            [op @ ("+" | "-"), a, b] => {
                self.add(symbols, a, negative)?;
                self.add(symbols, b, negative ^ (*op == "-"))
            }
            _ => None,
        }
    }
}

fn comparison(symbols: &Symbols, op: &str, a: &str, b: &str, negated: bool) -> Option<Fact> {
    let (lhs, rhs, strict) = match (op, negated) {
        ("<=", false) | (">", true) | ("=", _) => (a, b, false),
        (">=", false) | ("<", true) => (b, a, false),
        ("<", false) | (">=", true) => (a, b, true),
        (">", false) | ("<=", true) => (b, a, true),
        _ => return None,
    };
    let mut expr = Linear::default();
    expr.add(symbols, lhs, false)?;
    expr.add(symbols, rhs, true)?;
    let limit = expr
        .constant
        .checked_neg()?
        .checked_sub(i128::from(strict))?;
    let (i, j, c) = match expr.nodes.as_slice() {
        [] => (0, 0, limit),
        [x] => (*x, x ^ 1, limit.checked_mul(2)?),
        [x, y] => (*x, y ^ 1, limit),
        _ => return None,
    };
    let bound = Bound { i, j, c };
    if op != "=" {
        return Some(Fact::Le(bound));
    }
    let reverse = Bound {
        i: j,
        j: i,
        c: c.checked_neg()?,
    };
    Some(if negated {
        Fact::Ne(bound, reverse)
    } else {
        Fact::Eq(bound, reverse)
    })
}

struct Matrix {
    d: Vec<Vec<Option<i128>>>,
}

impl Matrix {
    fn new(symbols: &Symbols) -> Option<Self> {
        if symbols.list.len() > MAX_SYMBOLS {
            return None;
        }
        let n = 2 * symbols.list.len().max(1);
        let mut d = vec![vec![None; n]; n];
        for (i, row) in d.iter_mut().enumerate() {
            row[i] = Some(0);
        }
        Some(Self { d })
    }

    fn tighten(&mut self, i: usize, j: usize, c: i128) {
        if self.d[i][j].is_none_or(|old| c < old) {
            self.d[i][j] = Some(c);
        }
    }

    fn insert(&mut self, Bound { i, j, c }: Bound) {
        self.tighten(i, j, c);
        self.tighten(j ^ 1, i ^ 1, c);
    }

    fn assume(&mut self, symbols: &Symbols, term: &str) -> bool {
        conjuncts(symbols, term, false, &mut |fact| {
            match fact {
                Fact::Le(bound) => self.insert(bound),
                Fact::Eq(a, b) => {
                    self.insert(a);
                    self.insert(b);
                }
                Fact::Ne(..) => return false,
            }
            true
        })
    }

    // Integer tight closure, Bagnara, Hill & Zaffanella, Fig. 6.
    // None means arithmetic exceeded our budget, never a contradiction.
    fn close(&mut self) -> Option<bool> {
        let n = self.d.len();
        for k in 0..n {
            for i in 0..n {
                let Some(left) = self.d[i][k] else { continue };
                for j in 0..n {
                    if let Some(right) = self.d[k][j] {
                        self.tighten(i, j, left.checked_add(right)?);
                    }
                }
            }
            if self.d[k][k]? < 0 {
                return Some(false);
            }
        }
        // d[i][!i] bounds twice a signed variable. Negative odd limits
        // round down too. Opposite rounded bounds must still be consistent.
        let unary: Vec<_> = (0..n)
            .map(|i| self.d[i][i ^ 1].map(|c| c.div_euclid(2)))
            .collect();
        for i in (0..n).step_by(2) {
            if let (Some(a), Some(b)) = (unary[i], unary[i ^ 1]) {
                if a.checked_add(b)? < 0 {
                    return Some(false);
                }
            }
        }
        for (i, &a) in unary.iter().enumerate() {
            let Some(a) = a else { continue };
            for (j, &b) in unary.iter().enumerate() {
                if let Some(b) = b {
                    self.tighten(i, j ^ 1, a.checked_add(b)?);
                }
            }
        }
        Some(true)
    }

    fn entails(&self, fact: Fact) -> bool {
        let le = |b: Bound| self.d[b.i][b.j].is_some_and(|v| v <= b.c);
        let lt = |b: Bound| self.d[b.i][b.j].is_some_and(|v| v < b.c);
        match fact {
            Fact::Le(b) => le(b),
            Fact::Eq(a, b) => le(a) && le(b),
            Fact::Ne(a, b) => lt(a) || lt(b),
        }
    }
}

#[cfg(test)]
mod tests;
