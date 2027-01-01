//! Fixed-shape rules as data. A step passes if its premises and conclusion are
//! one instance of a row for its rule. A unit test evaluates every row over
//! all small assignments, so adding a row cannot add an invalid inference.
use super::sexp::{self, Sexp};
use super::term::{Env, Node, Op, Term, Terms};

/// Rule, unit premises, conclusion clause. Lower-case symbols are variables.
type Row = (&'static str, &'static [&'static str], &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    ("true", &[], "true"),
    ("false", &[], "(not false)"),
    ("not_not", &[], "(not (not (not a))) a"),
    ("equiv_pos1", &[], "(not (= a b)) a (not b)"),
    ("equiv_pos2", &[], "(not (= a b)) (not a) b"),
    ("equiv_neg1", &[], "(= a b) (not a) (not b)"),
    ("equiv_neg2", &[], "(= a b) a b"),
    ("implies_pos", &[], "(not (=> a b)) (not a) b"),
    ("implies_neg1", &[], "(=> a b) a"),
    ("implies_neg2", &[], "(=> a b) (not b)"),
    ("ite_pos1", &[], "(not (ite a b c)) a c"),
    ("ite_pos2", &[], "(not (ite a b c)) (not a) b"),
    ("ite_neg1", &[], "(ite a b c) a (not c)"),
    ("ite_neg2", &[], "(ite a b c) (not a) (not b)"),
    ("equiv1", &["(= a b)"], "(not a) b"),
    ("equiv2", &["(= a b)"], "a (not b)"),
    ("not_equiv1", &["(not (= a b))"], "a b"),
    ("not_equiv2", &["(not (= a b))"], "(not a) (not b)"),
    ("implies", &["(=> a b)"], "(not a) b"),
    ("not_implies1", &["(not (=> a b))"], "a"),
    ("not_implies2", &["(not (=> a b))"], "(not b)"),
    ("ite1", &["(ite a b c)"], "a c"),
    ("ite2", &["(ite a b c)"], "(not a) b"),
    ("not_ite1", &["(not (ite a b c))"], "a (not c)"),
    ("not_ite2", &["(not (ite a b c))"], "(not a) (not b)"),
    ("symm", &["(= a b)"], "(= b a)"),
    ("refl", &[], "(= a a)"),
    ("implies_simplify", &[], "(= (=> (not a) (not b)) (=> b a))"),
    ("implies_simplify", &[], "(= (=> false a) true)"),
    ("implies_simplify", &[], "(= (=> a true) true)"),
    ("implies_simplify", &[], "(= (=> true a) a)"),
    ("implies_simplify", &[], "(= (=> a false) (not a))"),
    ("implies_simplify", &[], "(= (=> a a) true)"),
    ("implies_simplify", &[], "(= (=> (not a) a) a)"),
    ("implies_simplify", &[], "(= (=> a (not a)) (not a))"),
    ("implies_simplify", &[], "(= (=> (=> a b) b) (or a b))"),
    ("equiv_simplify", &[], "(= (= (not a) (not b)) (= a b))"),
    ("equiv_simplify", &[], "(= (= a a) true)"),
    ("equiv_simplify", &[], "(= (= a (not a)) false)"),
    ("equiv_simplify", &[], "(= (= (not a) a) false)"),
    ("equiv_simplify", &[], "(= (= true a) a)"),
    ("equiv_simplify", &[], "(= (= a true) a)"),
    ("equiv_simplify", &[], "(= (= false a) (not a))"),
    ("equiv_simplify", &[], "(= (= a false) (not a))"),
    ("la_rw_eq", &[], "(= (= a b) (and (<= a b) (<= b a)))"),
    ("la_disequality", &[], "(or (= a b) (not (<= a b)) (not (<= b a)))"),
    ("la_totality", &[], "(or (<= a b) (<= b a))"),
];

struct Schema {
    rule: &'static str,
    premises: Vec<Sexp>,
    clause: Vec<Sexp>,
}

pub(super) struct Schemas(Vec<Schema>);

fn matches(terms: &Terms, pattern: &Sexp, t: Term, bound: &mut Env) -> bool {
    match pattern {
        Sexp::Symbol(s) if s == "true" || s == "false" => *terms.node(t) == Node::Bool(s == "true"),
        Sexp::Symbol(name) => match bound.iter().find(|(n, _)| n == name) {
            Some((_, old)) => *old == t,
            None => {
                bound.push((name.clone(), t));
                true
            }
        },
        Sexp::List(items) => {
            let [head, patterns @ ..] = items.as_slice() else {
                return false;
            };
            let op = head.symbol().and_then(Op::parse);
            let Some(args) = op.and_then(|op| terms.args(op, t)) else {
                return false;
            };
            all_match(terms, patterns, args, bound)
        }
        _ => false,
    }
}

fn all_match(terms: &Terms, patterns: &[Sexp], args: &[Term], bound: &mut Env) -> bool {
    patterns.len() == args.len()
        && patterns
            .iter()
            .zip(args)
            .all(|(p, a)| matches(terms, p, *a, bound))
}

impl Schemas {
    pub fn new() -> Result<Self, String> {
        let parse = |(rule, premises, clause): &Row| {
            Ok(Schema {
                rule,
                premises: sexp::parse(&premises.join(" "))?,
                clause: sexp::parse(clause)?,
            })
        };
        ROWS.iter().map(parse).collect::<Result<_, _>>().map(Self)
    }

    /// `None` when no row describes `rule`.
    pub fn check(
        &self,
        terms: &Terms,
        rule: &str,
        premises: &[Term],
        clause: &[Term],
    ) -> Option<bool> {
        let mut rows = self.0.iter().filter(|s| s.rule == rule).peekable();
        rows.peek()?;
        Some(rows.any(|s| {
            let mut bound = Env::new();
            all_match(terms, &s.premises, premises, &mut bound)
                && all_match(terms, &s.clause, clause, &mut bound)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::arith::Arith;
    use super::super::term::Sort;
    use super::*;

    /// Substitutes constants for the variables of every row. Ill-sorted
    /// instances are skipped because the kernel cannot build them.
    #[test]
    fn every_row_is_valid_under_all_small_assignments() {
        for (rule, premises, clause) in ROWS {
            let mut terms = Terms::new();
            let mut arith = Arith::default();
            let values: Vec<Term> = sexp::parse("true false 0 1 2")
                .unwrap()
                .iter()
                .map(|v| terms.parse_closed(v).unwrap())
                .collect();
            let truth = terms.boolean(true);
            let premises = sexp::parse(&premises.join(" ")).unwrap();
            let clause = sexp::parse(clause).unwrap();
            let mut instances = 0;
            for i in 0..values.len().pow(3) {
                let mut env = Env::new();
                for (k, name) in ["a", "b", "c"].into_iter().enumerate() {
                    let v = values[i / values.len().pow(k as u32) % values.len()];
                    env.push((name.into(), v));
                }
                let mut holds = |s: &Sexp| {
                    let t = terms.parse(s, &mut env).ok()?;
                    (terms.sort(t) == Sort::Bool).then_some(())?;
                    Some(arith.evaluates_to(&terms, t, truth).is_ok())
                };
                let given: Option<Vec<bool>> = premises.iter().map(&mut holds).collect();
                let shown: Option<Vec<bool>> = clause.iter().map(&mut holds).collect();
                let (Some(given), Some(shown)) = (given, shown) else {
                    continue;
                };
                instances += 1;
                assert!(
                    given.contains(&false) || shown.contains(&true),
                    "{rule}: assignment {i}"
                );
            }
            assert!(instances > 0, "{rule}");
        }
    }
}
