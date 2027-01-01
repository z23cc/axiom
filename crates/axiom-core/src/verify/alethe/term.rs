//! Hash-consed QF_LIA terms. Every term is sort-checked when it is built, so
//! equal handles mean equal terms and rules never see an ill-sorted one.
//!
//! There is deliberately no Real sort. Integer tightening and the pinned RARE
//! rules are unsound over Real, so a Real literal is an error.
use super::int::Int;
use super::sexp::{MAX_DEPTH, Sexp};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Term(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sort {
    Bool,
    Int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Op {
    Not,
    And,
    Or,
    Implies,
    Eq,
    Ite,
    Lt,
    Le,
    Ge,
    Gt,
    Add,
    Sub,
    Mul,
    // Interpreted only on constants. A refutation that treats other uses as
    // arbitrary functions also holds for integer division.
    Div,
    Mod,
}

impl Op {
    pub fn parse(name: &str) -> Option<Op> {
        Some(match name {
            "not" => Op::Not,
            "and" => Op::And,
            "or" => Op::Or,
            "=>" => Op::Implies,
            "=" => Op::Eq,
            "ite" => Op::Ite,
            "<" => Op::Lt,
            "<=" => Op::Le,
            ">=" => Op::Ge,
            ">" => Op::Gt,
            "+" => Op::Add,
            "-" => Op::Sub,
            "*" => Op::Mul,
            "div" => Op::Div,
            "mod" => Op::Mod,
            _ => return None,
        })
    }

    fn sort(self, args: &[Sort]) -> Option<Sort> {
        use Sort::{Bool, Int};
        let all = |s| args.iter().all(|a| *a == s);
        match (self, args) {
            (Op::Not, [Bool]) => Some(Bool),
            (Op::And | Op::Or, [_, ..]) if all(Bool) => Some(Bool),
            (Op::Implies, [Bool, Bool]) => Some(Bool),
            (Op::Eq, [a, b]) if a == b => Some(Bool),
            (Op::Ite, [Bool, a, b]) if a == b => Some(*a),
            (Op::Lt | Op::Le | Op::Ge | Op::Gt, [Int, Int]) => Some(Bool),
            (Op::Sub, [_, ..]) | (Op::Add | Op::Mul, [_, _, ..]) if all(Int) => Some(Int),
            (Op::Div | Op::Mod, [Int, Int]) => Some(Int),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Node {
    Bool(bool),
    Int(Int),
    Var(String),
    App(Op, Vec<Term>),
}

struct Entry {
    node: Node,
    sort: Sort,
    depth: usize,
}

/// Names bound to terms, innermost last.
pub(super) type Env = Vec<(String, Term)>;

pub(super) struct Terms {
    entries: Vec<Entry>,
    index: HashMap<Node, Term>,
    declared: HashMap<String, Term>,
    named: HashMap<String, Term>,
}

fn reserved(name: &str) -> bool {
    Op::parse(name).is_some() || matches!(name, "true" | "false" | "let" | "!" | "cl" | "")
}

pub(super) fn parse_sort(s: &Sexp) -> Result<Sort, String> {
    match s.symbol() {
        Some("Bool") => Ok(Sort::Bool),
        Some("Int") => Ok(Sort::Int),
        _ => Err(format!("unsupported sort {s:?}")),
    }
}

impl Terms {
    pub fn new() -> Self {
        Terms {
            entries: vec![],
            index: HashMap::new(),
            declared: HashMap::new(),
            named: HashMap::new(),
        }
    }

    fn intern(&mut self, node: Node, sort: Sort, depth: usize) -> Term {
        if let Some(t) = self.index.get(&node) {
            return *t;
        }
        let t = Term(self.entries.len());
        self.entries.push(Entry {
            node: node.clone(),
            sort,
            depth,
        });
        self.index.insert(node, t);
        t
    }

    pub fn node(&self, t: Term) -> &Node {
        &self.entries[t.0].node
    }

    pub fn sort(&self, t: Term) -> Sort {
        self.entries[t.0].sort
    }

    /// The arguments of `t` if it applies `op`.
    pub fn args(&self, op: Op, t: Term) -> Option<&[Term]> {
        match self.node(t) {
            Node::App(o, args) if *o == op => Some(args),
            _ => None,
        }
    }

    pub fn pair(&self, op: Op, t: Term) -> Option<(Term, Term)> {
        match self.args(op, t)? {
            [a, b] => Some((*a, *b)),
            _ => None,
        }
    }

    pub fn boolean(&mut self, b: bool) -> Term {
        self.intern(Node::Bool(b), Sort::Bool, 0)
    }

    pub fn app(&mut self, op: Op, args: Vec<Term>) -> Result<Term, String> {
        let sorts: Vec<Sort> = args.iter().map(|a| self.sort(*a)).collect();
        let sort = op
            .sort(&sorts)
            .ok_or_else(|| format!("ill-sorted application of {op:?} to {sorts:?}"))?;
        let deepest = args.iter().map(|a| self.entries[a.0].depth).max();
        let depth = deepest.unwrap_or(0) + 1;
        if depth > MAX_DEPTH {
            return Err(format!("term nested deeper than {MAX_DEPTH}"));
        }
        Ok(self.intern(Node::App(op, args), sort, depth))
    }

    pub fn not(&mut self, t: Term) -> Result<Term, String> {
        self.app(Op::Not, vec![t])
    }

    /// Strips every outer negation. Returns whether an even number was removed.
    pub fn literal(&self, mut t: Term) -> (bool, Term) {
        let mut positive = true;
        while let Some([inner]) = self.args(Op::Not, t) {
            t = *inner;
            positive = !positive;
        }
        (positive, t)
    }

    pub fn declare(&mut self, name: &str, sort: Sort) -> Result<Term, String> {
        // `@` names belong to the proof. `(! t :named n)` must not capture a constant.
        if reserved(name)
            || name.starts_with('@')
            || self.declared.contains_key(name)
            || self.named.contains_key(name)
        {
            return Err(format!("cannot declare '{name}'"));
        }
        let t = self.intern(Node::Var(name.into()), sort, 0);
        self.declared.insert(name.into(), t);
        Ok(t)
    }

    fn name(&mut self, name: &str, t: Term) -> Result<(), String> {
        if reserved(name) || self.declared.contains_key(name) {
            return Err(format!("cannot name a term '{name}'"));
        }
        // cvc5 repeats a definition inside the first use of an enclosing term.
        match self.named.insert(name.into(), t) {
            Some(old) if old != t => Err(format!("conflicting definitions of '{name}'")),
            _ => Ok(()),
        }
    }

    pub(crate) fn parse_closed(&mut self, s: &Sexp) -> Result<Term, String> {
        self.parse(s, &mut Env::new())
    }

    pub fn parse(&mut self, s: &Sexp, env: &mut Env) -> Result<Term, String> {
        match s {
            Sexp::Number(n) => {
                let value = Int::parse(n)?;
                Ok(self.intern(Node::Int(value), Sort::Int, 0))
            }
            Sexp::Symbol(name) => {
                if let Some((_, t)) = env.iter().rev().find(|(n, _)| n == name) {
                    return Ok(*t);
                }
                match name.as_str() {
                    "true" => Ok(self.boolean(true)),
                    "false" => Ok(self.boolean(false)),
                    _ => (self.declared.get(name))
                        .or_else(|| self.named.get(name))
                        .copied()
                        .ok_or_else(|| format!("undefined symbol '{name}'")),
                }
            }
            Sexp::List(items) => match items.as_slice() {
                [Sexp::Symbol(head), body, attribute, Sexp::Symbol(name)] if head == "!" => {
                    if !attribute.is_keyword(":named") {
                        return Err("unsupported term attribute".into());
                    }
                    let t = self.parse(body, env)?;
                    self.name(name, t)?;
                    Ok(t)
                }
                [Sexp::Symbol(head), Sexp::List(bindings), body] if head == "let" => {
                    // Bindings are parallel. None of them sees the others.
                    let mut bound = Env::new();
                    for binding in bindings {
                        let Some([Sexp::Symbol(name), value]) = binding.list() else {
                            return Err("malformed let binding".into());
                        };
                        if reserved(name) || bound.iter().any(|(n, _)| n == name) {
                            return Err(format!("cannot bind '{name}'"));
                        }
                        bound.push((name.clone(), self.parse(value, env)?));
                    }
                    let outer = env.len();
                    env.append(&mut bound);
                    let t = self.parse(body, env);
                    env.truncate(outer);
                    t
                }
                [Sexp::Symbol(head), args @ ..] => {
                    let op = Op::parse(head)
                        .ok_or_else(|| format!("unsupported function or operator '{head}'"))?;
                    let args = args
                        .iter()
                        .map(|a| self.parse(a, env))
                        .collect::<Result<_, _>>()?;
                    self.app(op, args)
                }
                _ => Err("malformed term".into()),
            },
            _ => Err(format!("malformed term {s:?}")),
        }
    }
}
