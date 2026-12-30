//! Symbolic values, SMT-LIB2 symbol table with term sharing, and path state.

use super::*;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum SymVal {
    Int(String, TypeExpr),
    Bool(String),
    Float(String),
    /// A value with no SMT term, e.g. a string or a float outside the supported subset. The type has no alias
    /// left: an integer must not hide here, because its operators can fault.
    Opaque(TypeExpr),
    Unit,
    Struct(String, BTreeMap<String, SymVal>),
    Variant(String, String, BTreeMap<String, SymVal>),
    /// One concrete Variant per constructor, with disjoint, exhaustive guards.
    Variants(String, Vec<(String, SymVal)>),
    /// Tracked `Vec` (`Vec`, `Vec<f64>`, `Vec<str>`) modeled in SMT Array theory (`arr` for `u64`
    /// elements + exact symbolic `len` for bounds-safety proofs on all `Vec` element types).
    Vec {
        arr: String,
        len: String,
        ty_name: String,
        elem_ty: TypeExpr,
    },
    /// Tracked integer-keyed `Map` (`Map`, `Map<u64, u64>`, `Map<u64, i64>`) modeled in SMT Array theory.
    Map {
        vals: String,
        has: String,
        len: String,
        ty_name: String,
        val_ty: TypeExpr,
    },
}

impl SymVal {
    pub(super) fn smt_expr(&self) -> Option<String> {
        match self {
            SymVal::Int(s, _) | SymVal::Bool(s) => Some(s.clone()),
            _ => None,
        }
    }

    pub(super) fn ty(&self) -> TypeExpr {
        match self {
            SymVal::Int(_, t) | SymVal::Opaque(t) => t.clone(),
            SymVal::Bool(_) => TypeExpr::Bool,
            SymVal::Float(_) => TypeExpr::F64,
            SymVal::Unit => TypeExpr::Unit,
            SymVal::Struct(n, _) | SymVal::Variants(n, _) => TypeExpr::Named(n.clone()),
            SymVal::Variant(ts, v, _) => TypeExpr::Typestate(ts.clone(), v.clone()),
            SymVal::Vec { ty_name, .. } => TypeExpr::Named(ty_name.clone()),
            SymVal::Map { ty_name, .. } => TypeExpr::Named(ty_name.clone()),
        }
    }

    /// The low 64 bits of an unbounded SMT integer, read as `ty`.
    pub(super) fn wrapped(ty: TypeExpr, s: &str) -> Self {
        let s = if ty == TypeExpr::I64 {
            format!("(- (mod (+ {s} {TWO_63}) {TWO_64}) {TWO_63})")
        } else {
            format!("(mod {s} {TWO_64})")
        };
        SymVal::Int(s, ty)
    }

    /// Both sides of an integer operator or an `if` in their common type. As in an assignment,
    /// a `u64` that meets an `i64` becomes `i64`.
    pub(super) fn same_int_ty(l: Self, r: Self) -> (Self, Self) {
        if l.ty() == TypeExpr::I64 || r.ty() == TypeExpr::I64 {
            (l.into_i64(), r.into_i64())
        } else {
            (l, r)
        }
    }

    pub(super) fn into_i64(self) -> Self {
        match self {
            SymVal::Int(s, ty) if ty != TypeExpr::I64 => {
                if s.parse::<i64>().is_ok() {
                    SymVal::Int(s, TypeExpr::I64)
                } else {
                    Self::wrapped(TypeExpr::I64, &s)
                }
            }
            v => v,
        }
    }

    /// `self` written over `old`, whose type the variable keeps.
    pub(super) fn stored_over(self, old: Option<&Self>) -> Self {
        match (old.map(Self::ty), self) {
            (Some(TypeExpr::I64), v) => v.into_i64(),
            (Some(TypeExpr::U64), SymVal::Int(s, TypeExpr::I64)) => {
                Self::wrapped(TypeExpr::U64, &s)
            }
            (_, v) => v,
        }
    }

    /// Opaque values whose operators cannot fault.
    pub(super) fn is_float_or_str(&self) -> bool {
        matches!(self, SymVal::Opaque(TypeExpr::F64 | TypeExpr::Str))
    }
}

/// A constant of a proof. User names hold neither `!` nor `.`, so every other name has one.
pub(super) struct Symbol {
    pub(super) name: String,
    pub(super) sort: &'static str,
    /// The term that it is short for, or `None` if it can have any value.
    pub(super) term: Option<String>,
    /// Whether the program computes its value in a way that the proof does not follow. A
    /// counterexample that picks such a value need not be real.
    pub(super) untracked: bool,
}

#[derive(Default)]
pub(super) struct Symbols {
    pub(super) floats: bool,
    pub(super) list: Vec<Symbol>,
    pub(super) by_name: HashMap<String, usize>,
    pub(super) by_term: HashMap<String, usize>,
}

impl Symbols {
    /// A longer term gets a name. Each step of a program copies the terms it reads, so without
    /// names a term can double in size at every step.
    pub(super) const MAX_TERM: usize = 200;

    pub(super) fn add(&mut self, name: String, sort: &'static str, term: Option<String>) {
        self.by_name.insert(name.clone(), self.list.len());
        self.list.push(Symbol {
            name,
            sort,
            term,
            untracked: false,
        });
    }

    pub(super) fn declare(&mut self, name: &str, sort: &'static str) {
        if !self.by_name.contains_key(name) {
            self.add(name.to_string(), sort, None);
        }
    }

    /// `term`, or its name if it is long. The name means the same on every path.
    pub(super) fn short(&mut self, sort: &'static str, term: String) -> String {
        if term.len() <= Self::MAX_TERM {
            return term;
        }
        if let Some(&i) = self.by_term.get(&term) {
            return self.list[i].name.clone();
        }
        let i = self.list.len();
        let name = format!("!{i}");
        self.by_term.insert(term.clone(), i);
        self.add(name.clone(), sort, Some(term));
        name
    }

    /// The symbols in `terms`, and in the terms that these are short for.
    pub(super) fn reached_by<'t>(
        &'t self,
        terms: impl IntoIterator<Item = &'t String>,
    ) -> BTreeSet<usize> {
        let mut reached = BTreeSet::new();
        let mut todo: Vec<&String> = terms.into_iter().collect();
        while let Some(term) = todo.pop() {
            for token in term.split([' ', '(', ')']) {
                if let Some(&i) = self.by_name.get(token) {
                    if reached.insert(i) {
                        todo.extend(&self.list[i].term);
                    }
                }
            }
        }
        reached
    }

    /// Whether `ob` can fail because of a value that is untracked: one that its path or its
    /// claim mentions, also through what is assumed about the other values there.
    pub(super) fn depends_on_untracked(&self, ob: &Obligation) -> bool {
        let mut related = self.reached_by(ob.path_conds.iter().chain([&ob.assertion]));
        let mut assumptions: Vec<_> = ob
            .extra_assumptions
            .iter()
            .map(|a| self.reached_by([a]))
            .collect();
        loop {
            let known = related.len();
            assumptions.retain(|a| {
                let apart = a.is_disjoint(&related);
                if !apart {
                    related.extend(a);
                }
                apart
            });
            if related.len() == known {
                return related.iter().any(|&i| self.list[i].untracked);
            }
        }
    }
}

/// `op` is `div` or `mod`. Signed division rounds toward zero, while SMT-LIB rounds so that
/// the remainder is never negative.
pub(super) fn truncating(op: &str, ty: &TypeExpr, lhs: &str, rhs: &str) -> String {
    if *ty != TypeExpr::I64 {
        return format!("({op} {lhs} {rhs})");
    }
    format!("(let ((n! {lhs}) (d! {rhs})) (ite (>= n! 0) ({op} n! d!) (- ({op} (- n!) d!))))")
}

/// The content of a table column when the function starts.
pub(super) fn initial_column(table: &str, field: &str) -> String {
    format!("{table}.{field}!0")
}

pub(super) fn column_sort(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::Bool => "(Array Int Bool)",
        _ => "(Array Int Int)",
    }
}

#[derive(Debug, Clone)]
pub(super) struct Obligation {
    pub(super) clause_label: String,
    pub(super) fault_kind: String,
    pub(super) path_conds: Vec<String>,
    pub(super) assertion: String,
    pub(super) extra_assumptions: Vec<String>,
    pub(super) suggestions: Vec<String>,
    pub(super) inspect_exprs: Vec<(String, String)>, // (human_label, smt_expr)
}

#[derive(Debug, Clone, Default)]
pub(super) struct SymState {
    pub(super) vars: BTreeMap<String, SymVal>,
    /// What each `let` in scope hid, oldest first.
    pub(super) shadowed: Vec<(String, Option<SymVal>)>,
    /// The array in each (table, field) column that may differ from the initial one.
    pub(super) tables: BTreeMap<(String, String), String>,
    pub(super) path_conds: Vec<String>,
    pub(super) assumptions: Vec<String>,
    pub(super) inspect_exprs: Vec<(String, String)>,
    pub(super) returned: bool,
    pub(super) return_val: Option<SymVal>,
    pub(super) failed: bool,
}

impl SymState {
    /// Whether this path has left the function, by `return` or `fail`.
    pub(super) fn has_left(&self) -> bool {
        self.returned || self.failed
    }

    /// The start of a function body with `args` as its variables, called from `self`.
    pub(super) fn enter(&self, args: BTreeMap<String, SymVal>) -> Self {
        SymState {
            vars: args,
            tables: self.tables.clone(),
            path_conds: self.path_conds.clone(),
            assumptions: self.assumptions.clone(),
            inspect_exprs: self.inspect_exprs.clone(),
            ..SymState::default()
        }
    }

    /// The paths on which `cond` holds and does not hold.
    pub(super) fn split(self, cond: &str) -> (Self, Self) {
        let mut other = self.clone();
        other.path_conds.push(format!("(not {cond})"));
        let mut then = self;
        then.path_conds.push(cond.to_string());
        (then, other)
    }

    pub(super) fn column(&self, table: &str, field: &str) -> String {
        match self.tables.get(&(table.to_string(), field.to_string())) {
            Some(changed) => changed.clone(),
            None => initial_column(table, field),
        }
    }

    pub(super) fn var_tys(&self) -> impl Fn(&str) -> VarTy + '_ {
        |name| self.vars.get(name).map(|v| Some(v.ty()))
    }

    pub(super) fn bind(&mut self, name: &str, v: SymVal) {
        let hidden = self.vars.insert(name.to_string(), v);
        self.shadowed.push((name.to_string(), hidden));
    }

    /// Ends the scopes entered since `shadowed` had `depth` entries.
    pub(super) fn leave_scope(&mut self, depth: usize) {
        while self.shadowed.len() > depth {
            let Some((name, hidden)) = self.shadowed.pop() else {
                return;
            };
            match hidden {
                Some(v) => self.vars.insert(name, v),
                None => self.vars.remove(&name),
            };
        }
    }
}
