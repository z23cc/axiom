//! Symbolic values, SMT-LIB2 symbol table with term sharing, and path state.

use super::*;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum SymVal {
    Int(String, TypeExpr),
    Bool(String),
    Float(String),
    /// A `str`. Two of them have the same number `id` if and only if they have the same text.
    Text {
        id: String,
        len: String,
    },
    /// A value with no SMT term, e.g. a float outside the supported subset. The type has no alias
    /// left: an integer must not hide here, because its operators can fault.
    Opaque(TypeExpr),
    Unit,
    Struct(String, BTreeMap<String, SymVal>),
    Variant(String, String, BTreeMap<String, SymVal>),
    /// One concrete Variant per constructor, with disjoint, exhaustive guards.
    Variants(String, Vec<(String, SymVal)>),
    /// A mutable buffer or map whose contents are not modeled. Its length still
    /// changes through aliases, just like those of vectors and tracked maps.
    LengthOnly {
        ty_name: String,
        len: String,
        shared: bool,
    },
    /// A `Vec` of any type. `arr` holds the elements if they are integers and is empty if not.
    /// A container is `shared` if the program can have a second name for it. A change through one
    /// name is a change of all, so `SmtBuilder::changed` then forgets the others.
    Vec {
        arr: String,
        len: String,
        ty_name: String,
        elem_ty: TypeExpr,
        shared: bool,
    },
    /// A `Map` with keys of any type but `bool`. `vals` holds the values if they are integers and
    /// is empty if not.
    Map {
        vals: String,
        has: String,
        len: String,
        ty_name: String,
        val_ty: TypeExpr,
        shared: bool,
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
            SymVal::Text { .. } => TypeExpr::Str,
            SymVal::Unit => TypeExpr::Unit,
            SymVal::Struct(n, _) | SymVal::Variants(n, _) => TypeExpr::Named(n.clone()),
            SymVal::Variant(ts, v, _) => TypeExpr::Typestate(ts.clone(), v.clone()),
            SymVal::LengthOnly { ty_name, .. } | SymVal::Vec { ty_name, .. } => {
                TypeExpr::Named(ty_name.clone())
            }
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

    pub(super) fn into_u64(self) -> Self {
        match self {
            SymVal::Int(s, TypeExpr::I64) if s.parse::<u64>().is_err() => {
                Self::wrapped(TypeExpr::U64, &s)
            }
            SymVal::Int(s, _) => SymVal::Int(s, TypeExpr::U64),
            v => v,
        }
    }

    /// Whether this is a container, or a struct or an enum that owns one.
    pub(super) fn holds_container(&self) -> bool {
        self.any_container(&|_| true)
    }

    /// Calls `visit` with each container in this value.
    pub(super) fn containers_mut(&mut self, visit: &mut dyn FnMut(&mut SymVal)) {
        match self {
            SymVal::LengthOnly { .. } | SymVal::Vec { .. } | SymVal::Map { .. } => visit(self),
            SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => {
                fields.values_mut().for_each(|v| v.containers_mut(visit));
            }
            SymVal::Variants(_, cases) => {
                cases.iter_mut().for_each(|(_, v)| v.containers_mut(visit));
            }
            _ => {}
        }
    }

    /// Notes that each container in this value can have a second name.
    pub(super) fn share(&mut self) {
        self.containers_mut(&mut |v| {
            if let SymVal::LengthOnly { shared, .. }
            | SymVal::Vec { shared, .. }
            | SymVal::Map { shared, .. } = v
            {
                *shared = true;
            }
        });
    }

    pub(super) fn is_shared(&self) -> bool {
        self.any_container(&|v| {
            matches!(
                v,
                SymVal::LengthOnly { shared: true, .. }
                    | SymVal::Vec { shared: true, .. }
                    | SymVal::Map { shared: true, .. }
            )
        })
    }

    /// Whether a container in this value holds other values that can hold containers. A proof has
    /// no names for those, but the program can.
    pub(super) fn holds_nested(&self) -> bool {
        self.any_container(&|v| {
            let (SymVal::Vec { elem_ty: ty, .. } | SymVal::Map { val_ty: ty, .. }) = v else {
                return false;
            };
            matches!(
                ty,
                TypeExpr::Named(_) | TypeExpr::Typestate(..) | TypeExpr::Union(_)
            )
        })
    }

    fn any_container(&self, is_found: &dyn Fn(&SymVal) -> bool) -> bool {
        match self {
            SymVal::LengthOnly { .. } | SymVal::Vec { .. } | SymVal::Map { .. } => is_found(self),
            SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => {
                fields.values().any(|v| v.any_container(is_found))
            }
            SymVal::Variants(_, cases) => cases.iter().any(|(_, v)| v.any_container(is_found)),
            _ => false,
        }
    }

    /// Whether the operators have no SMT form and cannot fault.
    pub(super) fn is_float_or_str(&self) -> bool {
        matches!(self, SymVal::Opaque(TypeExpr::F64) | SymVal::Text { .. })
    }
}

/// A constant of a proof. Its name ends in `!` and its index, so no two are equal, and none is a
/// word of SMT-LIB, whatever the program calls its variables.
pub(super) struct Symbol {
    pub(super) name: String,
    pub(super) sort: &'static str,
    /// The term that it is short for, or `None` if it can have any value.
    pub(super) term: Option<String>,
    /// Whether the program computes its value in a way that the proof does not follow. A
    /// counterexample that picks such a value need not be real.
    pub(super) untracked: bool,
    /// The range of the elements of an array of integers.
    pub(super) elems: Option<Range>,
}

/// The least and the greatest value.
pub(super) type Range = (&'static str, &'static str);

pub(super) fn int_range(ty: &TypeExpr) -> Option<Range> {
    match ty {
        TypeExpr::U64 | TypeExpr::Key(_) => Some(("0", U64_MAX_STR)),
        TypeExpr::I64 => Some((I64_MIN_STR, I64_MAX_STR)),
        _ => None,
    }
}

pub(super) fn in_range(term: &str, (lo, hi): Range) -> String {
    format!("(and (>= {term} {lo}) (<= {term} {hi}))")
}

#[derive(Default)]
pub(super) struct Symbols {
    pub(super) floats: bool,
    pub(super) list: Vec<Symbol>,
    pub(super) by_name: HashMap<String, usize>,
    pub(super) by_term: HashMap<String, usize>,
    pub(super) occurrences: occurrences::Occurrences,
    /// The results of `array_sources`.
    pub(super) sources: HashMap<String, BTreeSet<usize>>,
    /// The numbers of the string literals.
    pub(super) texts: HashMap<String, usize>,
}

impl Symbols {
    pub(super) fn literal(&mut self, text: &str) -> SymVal {
        let next = self.texts.len();
        let id = *self.texts.entry(text.to_string()).or_insert(next);
        SymVal::Text {
            id: id.to_string(),
            len: text.len().to_string(),
        }
    }

    /// The bytes of each text, by its number. What a literal has in it is not known here, so a
    /// failure that depends on a byte is not a counterexample.
    pub(super) fn text_bytes(&mut self) -> &'static str {
        const BYTES: &str = "text.bytes";
        if !self.by_name.contains_key(BYTES) {
            self.add(BYTES.into(), "(Array Int (Array Int Int))", None);
            self.list.last_mut().expect("just added").untracked = true;
        }
        BYTES
    }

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
            elems: None,
        });
    }

    /// A new constant. `label` only makes the problem easier to read.
    pub(super) fn fresh(&mut self, label: &str, sort: &'static str) -> String {
        let simple = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
        let label = label.replace(|c| !simple(c), "_");
        let name = format!("{label}!{}", self.list.len());
        self.add(name.clone(), sort, None);
        name
    }

    /// A new array of integers that are all in `elems`.
    pub(super) fn fresh_array(&mut self, label: &str, elems: Range) -> String {
        let name = self.fresh(label, INT_ARRAY);
        self.list.last_mut().expect("just added").elems = Some(elems);
        name
    }

    /// The array constants that an element of the array `term` can come from.
    pub(super) fn array_sources(&mut self, term: &str) -> BTreeSet<usize> {
        if let Some(known) = self.sources.get(term) {
            return known.clone();
        }
        let found = if let Some(&i) = self.by_name.get(term) {
            match self.list[i].term.clone() {
                Some(term) => self.array_sources(&term),
                None => BTreeSet::from([i]),
            }
        } else {
            let inner = term.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
            match stmt::split_smt_args(inner.unwrap_or("")).as_slice() {
                ["store", array, _, _] => self.array_sources(array),
                ["ite", _, a, b] => {
                    let mut both = self.array_sources(a);
                    both.extend(self.array_sources(b));
                    both
                }
                _ => BTreeSet::new(),
            }
        };
        self.sources.insert(term.to_string(), found.clone());
        found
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
                if let Some(&i) = self.by_name.get(token)
                    && reached.insert(i)
                {
                    todo.extend(&self.list[i].term);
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

    pub(super) fn mentions_untracked(&self, term: &String) -> bool {
        let mentioned = self.reached_by([term]);
        mentioned.iter().any(|&i| self.list[i].untracked)
    }
}

pub(super) const INT_ARRAY: &str = "(Array Int Int)";
/// An array of zeros, for a container without elements.
pub(super) const ZEROS: &str = "((as const (Array Int Int)) 0)";

/// `op` is `div` or `mod`. Signed division rounds toward zero, while SMT-LIB rounds so that
/// the remainder is never negative.
pub(super) fn truncating(op: &str, ty: &TypeExpr, lhs: &str, rhs: &str) -> String {
    if *ty != TypeExpr::I64 {
        return format!("({op} {lhs} {rhs})");
    }
    format!("(let ((n! {lhs}) (d! {rhs})) (ite (>= n! 0) ({op} n! d!) (- ({op} (- n!) d!))))")
}

pub(super) fn column_sort(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::Bool => "(Array Int Bool)",
        _ => INT_ARRAY,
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

pub(super) type Columns = BTreeMap<(String, String), String>;

#[derive(Debug, Clone, Default)]
pub(super) struct SymState {
    pub(super) vars: BTreeMap<String, SymVal>,
    /// The declared types of the variables that have one.
    pub(super) declared: BTreeMap<String, TypeExpr>,
    /// What each `let` in scope hid, oldest first.
    pub(super) shadowed: Vec<(String, Option<SymVal>, Option<TypeExpr>)>,
    /// The array in each (table, field) column.
    pub(super) tables: Columns,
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

    /// The start of the body of a function with `params`, called from `self`.
    pub(super) fn enter_fn(&self, params: &[Param], args: BTreeMap<String, SymVal>) -> Self {
        let declared = params.iter().map(|p| (p.name.clone(), p.ty.clone()));
        SymState {
            declared: declared.collect(),
            ..self.enter(args)
        }
    }

    /// Code with only `args` as its variables, which runs in `self`.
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

    pub(super) fn assume(&mut self, fact: String) {
        if !self.assumptions.contains(&fact) {
            self.assumptions.push(fact);
        }
    }

    pub(super) fn var_tys(&self) -> impl Fn(&str) -> VarTy + '_ {
        |name| self.vars.get(name).map(|v| Some(v.ty()))
    }

    pub(super) fn bind(&mut self, name: &str, v: SymVal, ty: Option<&TypeExpr>) {
        let hidden = self.vars.insert(name.to_string(), v);
        let hidden_ty = self.declared.remove(name);
        if let Some(ty) = ty {
            self.declared.insert(name.to_string(), ty.clone());
        }
        self.shadowed.push((name.to_string(), hidden, hidden_ty));
    }

    /// Ends the scopes entered since `shadowed` had `depth` entries.
    pub(super) fn leave_scope(&mut self, depth: usize) {
        while self.shadowed.len() > depth {
            let Some((name, hidden, hidden_ty)) = self.shadowed.pop() else {
                return;
            };
            match hidden_ty {
                Some(ty) => self.declared.insert(name.clone(), ty),
                None => self.declared.remove(&name),
            };
            match hidden {
                Some(v) => self.vars.insert(name, v),
                None => self.vars.remove(&name),
            };
        }
    }
}
