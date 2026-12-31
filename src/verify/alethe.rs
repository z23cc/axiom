//! Built-in checker for the Alethe refutations that cvc5 emits for Axiom's
//! QF_LIA obligations.
//!
//! Every step is checked against the exact statement of its rule. Anything the
//! checker does not recognize is an error, never a skipped step. The trusted
//! part is this module, its submodules and the RARE rules passed by the caller.
mod arith;
mod int;
mod schema;
mod sexp;
mod term;

use arith::Arith;
use schema::Schemas;
use sexp::Sexp;
use std::collections::{BTreeSet, HashMap, HashSet};
use term::{Env, Op, Sort, Term, Terms};

/// Room for every recursion up to `MAX_DEPTH` whatever the caller's stack. The
/// largest unoptimized frame is about 4 KiB.
const STACK: usize = sexp::MAX_DEPTH * 32 * 1024;

/// A trusted unconditional rewrite. `params` follows the order of `:args`.
struct RareRule {
    params: Vec<(String, Sort)>,
    conclusion: Sexp,
}

/// Commands between an anchor and the step that closes it. The bottom scope is
/// the proof itself and has no closing step.
struct Scope {
    closed_by: Option<String>,
    assumptions: Vec<(String, Term)>,
    clauses: HashMap<String, Vec<Term>>,
    last: Option<Vec<Term>>,
}

impl Scope {
    fn new(closed_by: Option<String>) -> Self {
        Scope {
            closed_by,
            assumptions: vec![],
            clauses: HashMap::new(),
            last: None,
        }
    }
}

struct Step<'a> {
    rule: &'a str,
    clause: Vec<Term>,
    premises: &'a [Sexp],
    args: &'a [Sexp],
    discharge: Option<&'a [Sexp]>,
}

struct Checker {
    terms: Terms,
    arith: Arith,
    schemas: Schemas,
    rules: HashMap<String, RareRule>,
    premises: HashSet<Term>,
    ids: HashSet<String>,
    scopes: Vec<Scope>,
}

/// Succeeds only if `proof` derives the empty clause from the assertions of
/// `problem`. `rules` holds the RARE declarations that `rare_rewrite` may use.
/// The caller must trust them. An empty string allows none.
pub fn check(problem: &str, proof: &str, rules: &str) -> Result<(), String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, || check_here(problem, proof, rules))
            .map_err(|e| format!("cannot start the proof checker: {e}"))?
            .join()
            .unwrap_or_else(|_| Err("the proof checker stopped unexpectedly".into()))
    })
}

fn check_here(problem: &str, proof: &str, rules: &str) -> Result<(), String> {
    let mut checker = Checker {
        terms: Terms::new(),
        arith: Arith::default(),
        schemas: Schemas::new()?,
        rules: rare_rules(rules).map_err(|e| format!("rewrite rules: {e}"))?,
        premises: HashSet::new(),
        ids: HashSet::new(),
        scopes: vec![Scope::new(None)],
    };
    checker
        .problem(problem)
        .map_err(|e| format!("problem: {e}"))?;
    checker.proof(proof).map_err(|e| format!("proof: {e}"))
}

fn rare_rules(src: &str) -> Result<HashMap<String, RareRule>, String> {
    let mut rules = HashMap::new();
    for declaration in sexp::parse(src)? {
        let Some(
            [
                Sexp::Symbol(command),
                Sexp::Symbol(name),
                Sexp::List(sorts),
                args,
                Sexp::List(order),
                conclusion_key,
                conclusion,
            ],
        ) = declaration.list()
        else {
            return Err("malformed declaration".into());
        };
        if command != "declare-rare-rule"
            || !args.is_keyword(":args")
            || !conclusion_key.is_keyword(":conclusion")
            || order.len() != sorts.len()
        {
            return Err(format!("unsupported declaration '{name}'"));
        }
        let params = sorts
            .iter()
            .zip(order)
            .map(|(declared, arg)| match declared.list() {
                Some([Sexp::Symbol(name), sort]) if arg.symbol() == Some(name) => {
                    Ok((name.clone(), term::parse_sort(sort)?))
                }
                _ => Err(format!("unsupported parameters in '{name}'")),
            })
            .collect::<Result<_, String>>()?;
        let conclusion = conclusion.clone();
        let rule = RareRule { params, conclusion };
        if rules.insert(name.clone(), rule).is_some() {
            return Err(format!("duplicate rule '{name}'"));
        }
    }
    Ok(rules)
}

fn unsupported(rule: &str) -> String {
    format!("unsupported rule '{rule}' (use --checker carcara for the external checker)")
}

impl Checker {
    fn problem(&mut self, src: &str) -> Result<(), String> {
        let commands = sexp::parse(src)?;
        let [logic, body @ .., last] = commands.as_slice() else {
            return Err("expected a logic, assertions and check-sat".into());
        };
        if !matches!(logic.list(), Some([a, b])
            if a.symbol() == Some("set-logic") && b.symbol() == Some("QF_LIA"))
        {
            return Err("expected (set-logic QF_LIA)".into());
        }
        if !matches!(last.list(), Some([a]) if a.symbol() == Some("check-sat")) {
            return Err("expected a final (check-sat)".into());
        }
        for command in body {
            let Some([Sexp::Symbol(name), args @ ..]) = command.list() else {
                return Err("malformed command".into());
            };
            match (name.as_str(), args) {
                ("declare-const", [Sexp::Symbol(name), sort]) => {
                    self.terms.declare(name, term::parse_sort(sort)?)?;
                }
                // Cvc5 assumes `(= name body)`. The body cannot mention its own
                // name, so the equation only fixes the value of a fresh constant.
                ("define-fun", [Sexp::Symbol(name), Sexp::List(params), sort, body])
                    if params.is_empty() =>
                {
                    let body = self.terms.parse_closed(body)?;
                    let sort = term::parse_sort(sort)?;
                    let constant = self.terms.declare(name, sort)?;
                    let equation = self.terms.app(Op::Eq, vec![constant, body])?;
                    self.premises.insert(equation);
                }
                ("assert", [body]) => {
                    let t = self.formula(body)?;
                    self.premises.insert(t);
                }
                _ => return Err(format!("unsupported command '{name}'")),
            }
        }
        Ok(())
    }

    fn formula(&mut self, s: &Sexp) -> Result<Term, String> {
        let t = self.terms.parse_closed(s)?;
        if self.terms.sort(t) != Sort::Bool {
            return Err("expected a formula".into());
        }
        Ok(t)
    }

    fn proof(&mut self, src: &str) -> Result<(), String> {
        let items = sexp::parse(src)?;
        let [Sexp::List(commands)] = items.as_slice() else {
            return Err("expected one parenthesized list of commands".into());
        };
        let mut refuted = false;
        for command in commands {
            let Some([Sexp::Symbol(kind), args @ ..]) = command.list() else {
                return Err("malformed command".into());
            };
            refuted = false;
            match (kind.as_str(), args) {
                ("assume", [Sexp::Symbol(id), formula]) => self
                    .assume(id, formula)
                    .map_err(|e| format!("assume {id}: {e}"))?,
                (
                    "step",
                    [
                        Sexp::Symbol(id),
                        Sexp::List(clause),
                        rule,
                        Sexp::Symbol(name),
                        rest @ ..,
                    ],
                ) if rule.is_keyword(":rule") => {
                    refuted = self
                        .step(id, clause, name, rest)
                        .map_err(|e| format!("step {id} ({name}): {e}"))?;
                }
                // An anchor with arguments binds variables. Quantifier-free
                // proofs with expanded lets do not need one.
                ("anchor", [step, Sexp::Symbol(id)]) if step.is_keyword(":step") => {
                    self.scopes.push(Scope::new(Some(id.clone())));
                }
                _ => return Err(format!("unsupported or malformed command '{kind}'")),
            }
        }
        if self.scopes.len() != 1 {
            return Err("a subproof is still open".into());
        }
        if !refuted {
            return Err("the last step does not derive the empty clause".into());
        }
        Ok(())
    }

    fn scope(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("the proof scope stays open")
    }

    fn record(&mut self, id: &str, clause: Vec<Term>) -> Result<(), String> {
        if !self.ids.insert(id.into()) {
            return Err("duplicate step name".into());
        }
        let scope = self.scope();
        scope.last = Some(clause.clone());
        scope.clauses.insert(id.into(), clause);
        Ok(())
    }

    fn assume(&mut self, id: &str, formula: &Sexp) -> Result<(), String> {
        let t = self.formula(formula)?;
        if self.scopes.len() > 1 {
            self.scope().assumptions.push((id.into(), t));
        } else if !self.premises.contains(&t) {
            return Err("not an assertion of the problem".into());
        }
        self.record(id, vec![t])
    }

    /// Returns whether the step derives the empty clause at the top level.
    fn step(
        &mut self,
        id: &str,
        clause: &[Sexp],
        rule: &str,
        mut attributes: &[Sexp],
    ) -> Result<bool, String> {
        let [cl, literals @ ..] = clause else {
            return Err("expected a clause".into());
        };
        if cl.symbol() != Some("cl") {
            return Err("expected a clause".into());
        }
        let mut step = Step {
            rule,
            clause: literals
                .iter()
                .map(|l| self.formula(l))
                .collect::<Result<_, _>>()?,
            premises: &[],
            args: &[],
            discharge: None,
        };
        let mut seen = HashSet::new();
        while let [Sexp::Keyword(key), Sexp::List(values), rest @ ..] = attributes {
            if !seen.insert(key) {
                return Err(format!("duplicate {key}"));
            }
            match key.as_str() {
                ":premises" => step.premises = values,
                ":args" => step.args = values,
                ":discharge" => step.discharge = Some(values),
                _ => return Err(format!("unsupported attribute {key}")),
            }
            attributes = rest;
        }
        if !attributes.is_empty() {
            return Err("malformed attributes".into());
        }
        if self.scope().closed_by.as_deref() == Some(id) {
            self.close_subproof(&step)?;
        } else {
            self.check_rule(&step)?;
        }
        let refuted = self.scopes.len() == 1 && step.clause.is_empty();
        self.record(id, step.clause)?;
        Ok(refuted)
    }

    /// Every local assumption must reappear negated, in order, because nothing
    /// else records that the conclusion depends on it.
    fn close_subproof(&mut self, step: &Step) -> Result<(), String> {
        if step.rule != "subproof" {
            return Err(unsupported(step.rule));
        }
        let scope = self.scopes.pop().ok_or("no open subproof")?;
        let discharged = step.discharge.ok_or("missing :discharge")?;
        let names = scope.assumptions.iter().map(|(id, _)| Some(id.as_str()));
        if !step.premises.is_empty()
            || !step.args.is_empty()
            || !discharged.iter().map(Sexp::symbol).eq(names)
        {
            return Err("must discharge exactly the local assumptions".into());
        }
        let mut expected = Vec::new();
        for (_, assumption) in &scope.assumptions {
            expected.push(self.terms.not(*assumption)?);
        }
        expected.push(match scope.last.as_deref() {
            Some([]) => self.terms.boolean(false),
            Some([t]) => *t,
            _ => return Err("the subproof must end with a unit clause".into()),
        });
        if step.clause != expected {
            return Err("conclusion does not match the subproof".into());
        }
        Ok(())
    }

    fn premise(&self, id: &Sexp) -> Result<&[Term], String> {
        let id = id.symbol().ok_or("malformed premise")?;
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.clauses.get(id))
            .map(Vec::as_slice)
            .ok_or_else(|| format!("premise '{id}' is not in scope"))
    }

    fn check_rule(&mut self, step: &Step) -> Result<(), String> {
        let rule = step.rule;
        if matches!(rule, "hole" | "trust") {
            return Err("the proof has an unproven step".into());
        }
        if step.discharge.is_some() {
            return Err("unexpected :discharge".into());
        }
        let clauses = step
            .premises
            .iter()
            .map(|p| self.premise(p).map(<[Term]>::to_vec))
            .collect::<Result<Vec<_>, _>>()?;
        let clause = &step.clause[..];

        // Rules over whole premise clauses.
        match rule {
            "resolution" | "th_resolution" => {
                no_args(step)?;
                return self.resolution(&clauses, clause);
            }
            "contraction" | "reordering" => {
                no_args(step)?;
                let [premise] = &clauses[..] else {
                    return Err("expected one premise".into());
                };
                let sorted = |c: &[Term]| {
                    let mut c = c.to_vec();
                    c.sort();
                    if rule == "contraction" {
                        c.dedup();
                    }
                    c
                };
                if clause.len() > premise.len() || sorted(clause) != sorted(premise) {
                    return Err("conclusion does not have the literals of the premise".into());
                }
                return Ok(());
            }
            _ => {}
        }

        // The remaining rules take unit premises.
        let units = clauses
            .iter()
            .map(|c| match c[..] {
                [t] => Ok(t),
                _ => Err("expected unit premises".to_string()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(valid) = self.schemas.check(&self.terms, rule, &units, clause) {
            no_args(step)?;
            return valid
                .then_some(())
                .ok_or_else(|| "not an instance of the rule".into());
        }
        match (rule, &units[..]) {
            ("cong", _) => {
                no_args(step)?;
                self.cong(&units, clause)
            }
            ("trans", _) => {
                no_args(step)?;
                self.trans(&units, clause)
            }
            ("rare_rewrite", []) => self.rare_rewrite(step),
            ("la_generic", []) => self.arith.farkas(&self.terms, clause, step.args),
            ("la_tautology", []) => {
                no_args(step)?;
                let literals = match clause {
                    [t] => self.terms.args(Op::Or, *t).unwrap_or(clause),
                    _ => return Err("expected a unit conclusion".into()),
                };
                let ones: Vec<_> = literals.iter().map(|_| Sexp::Number("1".into())).collect();
                self.arith.farkas(&self.terms, literals, &ones)
            }
            ("poly_simp" | "evaluate" | "aci_simp" | "and_simplify" | "or_simplify", []) => {
                no_args(step)?;
                let (a, b) = self.equation(clause)?;
                match rule {
                    "poly_simp" => self.arith.equal(&self.terms, a, b),
                    "evaluate" => self.arith.evaluates_to(&self.terms, a, b),
                    "aci_simp" => self.aci(a, b),
                    "and_simplify" => self.simplify(Op::And, a, b),
                    _ => self.simplify(Op::Or, a, b),
                }
            }
            ("poly_simp_rel", [premise]) => {
                no_args(step)?;
                self.poly_simp_rel(*premise, clause)
            }
            (
                "and" | "not_or" | "or" | "not_and" | "and_pos" | "and_neg" | "or_pos" | "or_neg",
                _,
            ) => self.nary(step, &units),
            (
                "rare_rewrite" | "la_generic" | "la_tautology" | "poly_simp" | "evaluate"
                | "aci_simp" | "and_simplify" | "or_simplify" | "poly_simp_rel",
                _,
            ) => Err("wrong number of premises".into()),
            _ => Err(unsupported(rule)),
        }
    }

    /// Reverse unit propagation: the premises and the negated conclusion must
    /// propagate to a conflict. This covers every chain of resolutions without
    /// having to guess the pivots that cvc5 omits.
    fn resolution(&self, premises: &[Vec<Term>], conclusion: &[Term]) -> Result<(), String> {
        if premises.len() < 2 {
            return Err("expected at least two premises".into());
        }
        let literals = |clause: &[Term]| -> BTreeSet<(bool, Term)> {
            clause.iter().map(|t| self.terms.literal(*t)).collect()
        };
        let premises: Vec<_> = premises.iter().map(|c| literals(c)).collect();
        let conclusion = literals(conclusion);
        if !conclusion
            .iter()
            .all(|l| premises.iter().any(|p| p.contains(l)))
        {
            return Err("a conclusion literal is not in any premise".into());
        }
        // Literals known to be false.
        let mut refuted = conclusion;
        let mut pending: Vec<_> = premises.iter().collect();
        loop {
            let before = pending.len();
            let mut next = Vec::new();
            for clause in pending {
                if clause
                    .iter()
                    .any(|(sign, t)| refuted.contains(&(!sign, *t)))
                {
                    continue;
                }
                let mut open = clause.iter().filter(|l| !refuted.contains(l));
                match (open.next(), open.next()) {
                    (None, _) => return Ok(()),
                    (Some((sign, t)), None) => {
                        refuted.insert((!sign, *t));
                    }
                    _ => next.push(clause),
                }
            }
            if next.len() == before {
                return Err("conclusion does not follow by resolution".into());
            }
            pending = next;
        }
    }

    fn equation(&self, clause: &[Term]) -> Result<(Term, Term), String> {
        match clause {
            [t] => self.terms.pair(Op::Eq, *t),
            _ => None,
        }
        .ok_or_else(|| "expected an equation".into())
    }

    fn cong(&self, premises: &[Term], clause: &[Term]) -> Result<(), String> {
        let (a, b) = self.equation(clause)?;
        if premises.is_empty() {
            return Err("expected premises".into());
        }
        let (term::Node::App(f, xs), term::Node::App(g, ys)) =
            (self.terms.node(a), self.terms.node(b))
        else {
            return Err("expected two applications".into());
        };
        if f != g || xs.len() != ys.len() {
            return Err("the two applications differ in shape".into());
        }
        // Premises follow the argument order and are omitted only for
        // arguments that are already identical.
        let mut premises = premises.iter().peekable();
        for (x, y) in xs.iter().zip(ys) {
            let justifies = |p: &&Term| {
                let sides = self.terms.pair(Op::Eq, **p);
                sides == Some((*x, *y)) || sides == Some((*y, *x))
            };
            if premises.next_if(justifies).is_none() && x != y {
                return Err("an argument pair has no premise".into());
            }
        }
        match premises.next() {
            None => Ok(()),
            Some(_) => Err("unused premise".into()),
        }
    }

    fn trans(&self, premises: &[Term], clause: &[Term]) -> Result<(), String> {
        let (start, end) = self.equation(clause)?;
        if premises.is_empty() {
            return Err("expected premises".into());
        }
        let mut at = start;
        for p in premises {
            match self.terms.pair(Op::Eq, *p) {
                Some((a, b)) if a == at => at = b,
                _ => return Err("the premises do not form a chain".into()),
            }
        }
        if at != end {
            return Err("the chain does not end at the conclusion".into());
        }
        Ok(())
    }

    fn rare_rewrite(&mut self, step: &Step) -> Result<(), String> {
        let [Sexp::Text(name), args @ ..] = step.args else {
            return Err("expected a rule name".into());
        };
        let rule =
            (self.rules.get(name)).ok_or_else(|| unsupported(&format!("rare_rewrite {name}")))?;
        if args.len() != rule.params.len() {
            return Err(format!("wrong number of arguments for '{name}'"));
        }
        let mut env = Env::new();
        for ((param, sort), arg) in rule.params.iter().zip(args) {
            let t = self.terms.parse_closed(arg)?;
            if self.terms.sort(t) != *sort {
                return Err(format!("'{param}' of '{name}' has the wrong sort"));
            }
            env.push((param.clone(), t));
        }
        let expected = self.terms.parse(&rule.conclusion, &mut env)?;
        if step.clause != [expected] {
            return Err(format!("not an instance of '{name}'"));
        }
        Ok(())
    }

    /// From `c·(x1 - x2) = d·(y1 - y2)` conclude `(x1 ⋈ x2) = (y1 ⋈ y2)`. An
    /// order relation also needs `c` and `d` to have the same sign.
    fn poly_simp_rel(&self, premise: Term, clause: &[Term]) -> Result<(), String> {
        let (left, right) = self.equation(clause)?;
        let scaled = |t: Term| {
            let (k, difference) = self.terms.pair(Op::Mul, t)?;
            Some((k, self.terms.pair(Op::Sub, difference)?))
        };
        let (Some((c, xs)), Some((d, ys))) = (match self.terms.pair(Op::Eq, premise) {
            Some((a, b)) => (scaled(a), scaled(b)),
            None => (None, None),
        }) else {
            return Err("malformed premise".into());
        };
        let c = arith::nonzero(&self.terms, c)?;
        let d = arith::nonzero(&self.terms, d)?;
        for op in [Op::Eq, Op::Lt, Op::Le, Op::Ge, Op::Gt] {
            if self.terms.pair(op, left) == Some(xs) && self.terms.pair(op, right) == Some(ys) {
                if op != Op::Eq && c.is_negative() != d.is_negative() {
                    return Err("the scale factors have opposite signs".into());
                }
                return Ok(());
            }
        }
        Err("conclusion does not match the premise".into())
    }

    /// Equal up to associativity, commutativity, repetition and the neutral
    /// element of one connective.
    fn aci(&mut self, a: Term, b: Term) -> Result<(), String> {
        for op in [Op::And, Op::Or] {
            if self.terms.args(op, a).is_none() && self.terms.args(op, b).is_none() {
                continue;
            }
            let neutral = self.terms.boolean(op == Op::And);
            let members = |t: Term| {
                let mut seen = BTreeSet::from([t]);
                let mut pending = vec![t];
                let mut out = BTreeSet::new();
                while let Some(t) = pending.pop() {
                    match self.terms.args(op, t) {
                        Some(args) => pending.extend(args.iter().filter(|a| seen.insert(**a))),
                        None if t != neutral => {
                            out.insert(t);
                        }
                        None => {}
                    }
                }
                out
            };
            if members(a) == members(b) {
                return Ok(());
            }
        }
        Err("the two sides differ by more than order, nesting or repetition".into())
    }

    /// `and_simplify` and `or_simplify` on one unflattened connective.
    fn simplify(&mut self, op: Op, a: Term, b: Term) -> Result<(), String> {
        let neutral = self.terms.boolean(op == Op::And);
        let absorbing = self.terms.boolean(op != Op::And);
        let args = self.terms.args(op, a).ok_or("malformed left side")?;
        let mut kept: Vec<Term> = Vec::new();
        for t in args {
            if *t != neutral && !kept.contains(t) {
                kept.push(*t);
            }
        }
        let literals: BTreeSet<_> = kept.iter().map(|t| self.terms.literal(*t)).collect();
        let expected = if kept.contains(&absorbing)
            || literals
                .iter()
                .any(|(sign, t)| literals.contains(&(!sign, *t)))
        {
            absorbing
        } else {
            match kept[..] {
                [] => neutral,
                [t] => t,
                _ => self.terms.app(op, kept)?,
            }
        };
        if b != expected {
            return Err("not the simplified form".into());
        }
        Ok(())
    }

    /// Introduction and elimination of `and` and `or` with any number of arguments.
    fn nary(&mut self, step: &Step, units: &[Term]) -> Result<(), String> {
        // (connective, under a negation, stated by a premise, selects one argument)
        let (op, negated, from_premise, selects) = match step.rule {
            "and" => (Op::And, false, true, true),
            "or" => (Op::Or, false, true, false),
            "not_and" => (Op::And, true, true, false),
            "not_or" => (Op::Or, true, true, true),
            "and_pos" => (Op::And, false, false, true),
            "or_pos" => (Op::Or, false, false, false),
            "and_neg" => (Op::And, true, false, false),
            "or_neg" => (Op::Or, true, false, true),
            _ => return Err(unsupported(step.rule)),
        };
        // A tautology `(cl ¬φ ψ...)` is the elimination `φ ⊢ ψ...` as a clause.
        let (fact, rest) = match (from_premise, units, &step.clause[..]) {
            (true, [fact], clause) => (*fact, clause),
            (false, [], [first, rest @ ..]) => {
                let fact = if negated {
                    self.terms.not(*first)?
                } else {
                    match self.terms.args(Op::Not, *first) {
                        Some([fact]) => *fact,
                        _ => return Err("not an instance of the rule".into()),
                    }
                };
                (fact, rest)
            }
            _ => return Err("not an instance of the rule".into()),
        };
        let connective = match (negated, self.terms.args(Op::Not, fact)) {
            (false, _) => Some(fact),
            (true, Some([inner])) => Some(*inner),
            _ => None,
        };
        let mut parts = connective
            .and_then(|t| self.terms.args(op, t))
            .ok_or("not an instance of the rule")?
            .to_vec();
        if selects {
            let index = match step.args {
                [Sexp::Number(n)] => n.parse::<usize>().ok(),
                _ => None,
            };
            let part = index.and_then(|i| parts.get(i).copied());
            parts = vec![part.ok_or("expected the index of an argument")?];
        } else {
            no_args(step)?;
        }
        if negated {
            for part in &mut parts {
                *part = self.terms.not(*part)?;
            }
        }
        if rest != parts {
            return Err("not an instance of the rule".into());
        }
        Ok(())
    }
}

fn no_args(step: &Step) -> Result<(), String> {
    if step.args.is_empty() {
        Ok(())
    } else {
        Err("unexpected :args".into())
    }
}
