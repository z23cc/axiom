use crate::ast::*;
use crate::fmt;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::verify::effects::{EffectScan, Effects, MethodTable};
use crate::verify::expr_ty::{base_name, container_method_ty, DeclaredTypes, VarTy};
use crate::z3_pool;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const U64_MAX_STR: &str = "18446744073709551615";
const I64_MIN_STR: &str = "(- 9223372036854775808)";
const I64_MAX_STR: &str = "9223372036854775807";
const TWO_63: &str = "9223372036854775808";
const TWO_64: &str = "18446744073709551616";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyStatus {
    Proven,
    ProofFailed,
    FallbackSim,
    Unchecked,
}

impl VerifyStatus {
    pub fn blocks_codegen(&self) -> bool {
        matches!(self, Self::ProofFailed | Self::FallbackSim)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            VerifyStatus::Proven => "PROVEN",
            VerifyStatus::ProofFailed => "PROOF_FAILED",
            VerifyStatus::FallbackSim => "FALLBACK_SIM",
            VerifyStatus::Unchecked => "UNCHECKED",
        }
    }

    pub fn badge(&self) -> &'static str {
        match self {
            VerifyStatus::Proven => "✓ Proven (SMT_T1)",
            VerifyStatus::ProofFailed => "✗ Proof Failed (SMT_T1)",
            VerifyStatus::FallbackSim => "◔ Needs Tier 2 Sim",
            VerifyStatus::Unchecked => "○ Unchecked",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Counterexample {
    pub violated_clause: String,
    pub fault: String,
    pub values: BTreeMap<String, String>,
    pub suggested_constraints: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FnVerification {
    pub fn_name: String,
    pub status: VerifyStatus,
    pub obligations_checked: usize,
    pub obligations_proven: usize,
    pub counterexample: Option<Counterexample>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum SymVal {
    Int(String, TypeExpr),
    Bool(String),
    /// A value that no SMT term stands for, such as an `f64` or a `str`. The type has no alias
    /// left: an integer must not hide here, because its operators can fault.
    Opaque(TypeExpr),
    Unit,
    Struct(String, BTreeMap<String, SymVal>),
    Variant(String, String, BTreeMap<String, SymVal>),
}

impl SymVal {
    fn smt_expr(&self) -> Option<String> {
        match self {
            SymVal::Int(s, _) | SymVal::Bool(s) => Some(s.clone()),
            _ => None,
        }
    }

    fn ty(&self) -> TypeExpr {
        match self {
            SymVal::Int(_, t) | SymVal::Opaque(t) => t.clone(),
            SymVal::Bool(_) => TypeExpr::Bool,
            SymVal::Unit => TypeExpr::Unit,
            SymVal::Struct(n, _) => TypeExpr::Named(n.clone()),
            SymVal::Variant(ts, v, _) => TypeExpr::Typestate(ts.clone(), v.clone()),
        }
    }

    /// The low 64 bits of an unbounded SMT integer, read as `ty`.
    fn wrapped(ty: TypeExpr, s: &str) -> Self {
        let s = if ty == TypeExpr::I64 {
            format!("(- (mod (+ {s} {TWO_63}) {TWO_64}) {TWO_63})")
        } else {
            format!("(mod {s} {TWO_64})")
        };
        SymVal::Int(s, ty)
    }

    /// Both sides of an integer operator or an `if` in their common type. As in an assignment,
    /// a `u64` that meets an `i64` becomes `i64`.
    fn same_int_ty(l: Self, r: Self) -> (Self, Self) {
        if l.ty() == TypeExpr::I64 || r.ty() == TypeExpr::I64 {
            (l.into_i64(), r.into_i64())
        } else {
            (l, r)
        }
    }

    fn into_i64(self) -> Self {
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
    fn stored_over(self, old: Option<&Self>) -> Self {
        match (old.map(Self::ty), self) {
            (Some(TypeExpr::I64), v) => v.into_i64(),
            (Some(TypeExpr::U64), SymVal::Int(s, TypeExpr::I64)) => {
                Self::wrapped(TypeExpr::U64, &s)
            }
            (_, v) => v,
        }
    }

    /// Whether it is a value whose operators cannot fault.
    fn is_float_or_str(&self) -> bool {
        matches!(self, SymVal::Opaque(TypeExpr::F64 | TypeExpr::Str))
    }
}

/// A constant of a proof. User names hold neither `!` nor `.`, so every other name has one.
struct Symbol {
    name: String,
    sort: &'static str,
    /// The term that it is short for, or `None` if it can have any value.
    term: Option<String>,
    /// Whether the program computes its value in a way that the proof does not follow. A
    /// counterexample that picks such a value need not be real.
    untracked: bool,
}

#[derive(Default)]
struct Symbols {
    list: Vec<Symbol>,
    by_name: HashMap<String, usize>,
    by_term: HashMap<String, usize>,
}

impl Symbols {
    /// A longer term gets a name. Each step of a program copies the terms it reads, so without
    /// names a term can double in size at every step.
    const MAX_TERM: usize = 200;

    fn add(&mut self, name: String, sort: &'static str, term: Option<String>) {
        self.by_name.insert(name.clone(), self.list.len());
        self.list.push(Symbol {
            name,
            sort,
            term,
            untracked: false,
        });
    }

    fn declare(&mut self, name: &str, sort: &'static str) {
        if !self.by_name.contains_key(name) {
            self.add(name.to_string(), sort, None);
        }
    }

    /// `term`, or its name if it is long. The name means the same on every path.
    fn short(&mut self, sort: &'static str, term: String) -> String {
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
    fn reached_by<'t>(&'t self, terms: impl IntoIterator<Item = &'t String>) -> BTreeSet<usize> {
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
    fn depends_on_untracked(&self, ob: &Obligation) -> bool {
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
fn truncating(op: &str, ty: &TypeExpr, lhs: &str, rhs: &str) -> String {
    if *ty != TypeExpr::I64 {
        return format!("({op} {lhs} {rhs})");
    }
    format!("(let ((n! {lhs}) (d! {rhs})) (ite (>= n! 0) ({op} n! d!) (- ({op} (- n!) d!))))")
}

/// The content of a table column when the function starts.
fn initial_column(table: &str, field: &str) -> String {
    format!("{table}.{field}!0")
}

fn column_sort(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::Bool => "(Array Int Bool)",
        _ => "(Array Int Int)",
    }
}

#[derive(Debug, Clone)]
struct Obligation {
    clause_label: String,
    fault_kind: String,
    path_conds: Vec<String>,
    assertion: String,
    extra_assumptions: Vec<String>,
    suggestions: Vec<String>,
    inspect_exprs: Vec<(String, String)>, // (human_label, smt_expr)
}

#[derive(Debug, Clone, Default)]
struct SymState {
    vars: BTreeMap<String, SymVal>,
    /// What each `let` in scope hid, oldest first.
    shadowed: Vec<(String, Option<SymVal>)>,
    /// The array in each (table, field) column that may differ from the initial one.
    tables: BTreeMap<(String, String), String>,
    path_conds: Vec<String>,
    assumptions: Vec<String>,
    inspect_exprs: Vec<(String, String)>,
    returned: bool,
    return_val: Option<SymVal>,
    failed: bool,
}

impl SymState {
    /// Whether this path has left the function, by `return` or `fail`.
    fn has_left(&self) -> bool {
        self.returned || self.failed
    }

    /// The start of a function body with `args` as its variables, called from `self`.
    fn enter(&self, args: BTreeMap<String, SymVal>) -> Self {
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
    fn split(self, cond: &str) -> (Self, Self) {
        let mut other = self.clone();
        other.path_conds.push(format!("(not {cond})"));
        let mut then = self;
        then.path_conds.push(cond.to_string());
        (then, other)
    }

    fn column(&self, table: &str, field: &str) -> String {
        match self.tables.get(&(table.to_string(), field.to_string())) {
            Some(changed) => changed.clone(),
            None => initial_column(table, field),
        }
    }

    fn var_tys(&self) -> impl Fn(&str) -> VarTy + '_ {
        |name| self.vars.get(name).map(|v| Some(v.ty()))
    }

    fn bind(&mut self, name: &str, v: SymVal) {
        let hidden = self.vars.insert(name.to_string(), v);
        self.shadowed.push((name.to_string(), hidden));
    }

    /// Ends the scopes entered since `shadowed` had `depth` entries.
    fn leave_scope(&mut self, depth: usize) {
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

struct SmtBuilder<'a> {
    structs: &'a BTreeMap<String, StructDef>,
    tables: &'a BTreeMap<String, TableDef>,
    typestates: &'a BTreeMap<String, TypestateDef>,
    fns: &'a BTreeMap<String, FnDef>,
    refinements: &'a BTreeMap<String, RefinementTypeDef>,
    types: &'a DeclaredTypes,
    effects: EffectScan<'a>,
    drop_writers: &'a BTreeSet<String>,
    symbols: Symbols,
    fresh_counter: usize,
    inline_depth: usize,
    obligations: Vec<Obligation>,
    unsupported_reason: Option<String>,
    cur_fn_name: String,
    cur_fn_decreases: Option<Expr>,
    entry_decreases_smt: Option<String>,
    in_measure: bool,
}

impl<'a> SmtBuilder<'a> {
    /// Marks every constant that `make` creates as untracked.
    fn untracked<T>(&mut self, make: impl FnOnce(&mut Self) -> T) -> T {
        let first = self.symbols.list.len();
        let made = make(self);
        for symbol in &mut self.symbols.list[first..] {
            symbol.untracked = true;
        }
        made
    }

    fn short(&mut self, v: SymVal) -> SymVal {
        match v {
            SymVal::Int(s, ty) => SymVal::Int(self.symbols.short("Int", s), ty),
            SymVal::Bool(s) => SymVal::Bool(self.symbols.short("Bool", s)),
            v => v,
        }
    }

    /// The value that is `then` if `cond` holds, else `other`. `None` if no term can say so.
    fn either(&mut self, cond: &str, then: SymVal, other: SymVal) -> Option<SymVal> {
        if then == other {
            return Some(then);
        }
        let ite = |a: &str, b: &str| format!("(ite {cond} {a} {b})");
        Some(match SymVal::same_int_ty(then, other) {
            (SymVal::Int(a, ty), SymVal::Int(b, _)) => self.short(SymVal::Int(ite(&a, &b), ty)),
            (SymVal::Bool(a), SymVal::Bool(b)) => self.short(SymVal::Bool(ite(&a, &b))),
            (SymVal::Struct(n, a), SymVal::Struct(m, b)) if n == m => {
                SymVal::Struct(n, self.either_fields(cond, a, b)?)
            }
            (SymVal::Variant(ts, v, a), SymVal::Variant(us, w, b)) if ts == us && v == w => {
                SymVal::Variant(ts, v, self.either_fields(cond, a, b)?)
            }
            _ => return None,
        })
    }

    fn either_fields(
        &mut self,
        cond: &str,
        then: BTreeMap<String, SymVal>,
        mut other: BTreeMap<String, SymVal>,
    ) -> Option<BTreeMap<String, SymVal>> {
        then.into_iter()
            .map(|(name, v)| {
                let merged = self.either(cond, v, other.remove(&name)?)?;
                Some((name, merged))
            })
            .collect()
    }

    /// The result of a checked operator. A `u64` result is in range, because that is an
    /// obligation of its own. There is none for `i64`, so there the result wraps, as it does
    /// in compiled code. `s` may leave the range by at most 2^64, which needs no `mod`.
    fn checked(&self, ty: TypeExpr, s: String) -> SymVal {
        if ty != TypeExpr::I64 || self.in_measure {
            return SymVal::Int(s, ty);
        }
        SymVal::Int(
            format!(
                "(let ((r! {s})) (ite (>= r! {TWO_63}) (- r! {TWO_64}) \
                 (ite (< r! (- {TWO_63})) (+ r! {TWO_64}) r!)))"
            ),
            ty,
        )
    }

    /// A `decreases` measure. It never runs, so it counts in unbounded integers: `x + 1`
    /// stays a valid measure for an `i64` `x`.
    fn eval_measure(
        &mut self,
        measure: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        self.in_measure = true;
        let term = self.eval_scalar(measure, state, initial, false);
        self.in_measure = false;
        term
    }

    /// `v` stored under the declared type `ty`. An integer literal reads as `u64`, so without
    /// this a signed value would be wrapped, divided and joined as an unsigned one.
    fn conform(&self, v: SymVal, ty: &TypeExpr) -> SymVal {
        match ty {
            TypeExpr::I64 => v.into_i64(),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.conform(v, inner),
            TypeExpr::Named(name) => match self.refinements.get(name) {
                Some(alias) => self.conform(v, &alias.base_ty),
                // `let m: Map<u64, i64> = Map.new()` gives the elements their type.
                None if container_method_ty(name, "len").is_some() => {
                    SymVal::Struct(name.clone(), BTreeMap::new())
                }
                None => v,
            },
            _ => v,
        }
    }

    fn conform_fields(
        &self,
        fields: &mut BTreeMap<String, SymVal>,
        declared: Option<&Vec<FieldDef>>,
    ) {
        for f in declared.into_iter().flatten() {
            if let Some(v) = fields.remove(&f.name) {
                fields.insert(f.name.clone(), self.conform(v, &f.ty));
            }
        }
    }

    fn make_param_val(
        &mut self,
        prefix: &str,
        human_prefix: &str,
        ty: &TypeExpr,
        assumptions: &mut Vec<String>,
        inspect: &mut Vec<(String, String)>,
    ) -> SymVal {
        match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => {
                self.symbols.declare(prefix, "Int");
                assumptions.push(format!(
                    "(and (>= {} 0) (<= {} {}))",
                    prefix, prefix, U64_MAX_STR
                ));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), ty.clone())
            }
            TypeExpr::I64 => {
                self.symbols.declare(prefix, "Int");
                assumptions.push(format!(
                    "(and (>= {} {}) (<= {} {}))",
                    prefix, I64_MIN_STR, prefix, I64_MAX_STR
                ));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), TypeExpr::I64)
            }
            TypeExpr::Bool => {
                self.symbols.declare(prefix, "Bool");
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Bool(prefix.to_string())
            }
            TypeExpr::F64 | TypeExpr::Str => SymVal::Opaque(ty.clone()),
            TypeExpr::Unit => SymVal::Unit,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.make_param_val(prefix, human_prefix, inner, assumptions, inspect)
            }
            TypeExpr::Named(sname) => {
                if let Some(td) = self.refinements.get(sname) {
                    return self.make_param_val(
                        prefix,
                        human_prefix,
                        &td.base_ty,
                        assumptions,
                        inspect,
                    );
                }
                let mut fields = BTreeMap::new();
                if let Some(sdef) = self.structs.get(sname) {
                    for f in &sdef.fields {
                        let f_smt = format!("{}.{}", prefix, f.name);
                        let f_human = format!("{}.{}", human_prefix, f.name);
                        let v = self.make_param_val(&f_smt, &f_human, &f.ty, assumptions, inspect);
                        fields.insert(f.name.clone(), v);
                    }
                }
                SymVal::Struct(sname.clone(), fields)
            }
            TypeExpr::Typestate(ts_name, var_name) => {
                let mut fields = BTreeMap::new();
                if let Some(ts) = self.typestates.get(ts_name) {
                    if let Some(vdef) = ts.variants.iter().find(|v| &v.name == var_name) {
                        for f in &vdef.fields {
                            let f_smt = format!("{}.{}", prefix, f.name);
                            let f_human = format!("{}.{}", human_prefix, f.name);
                            let v =
                                self.make_param_val(&f_smt, &f_human, &f.ty, assumptions, inspect);
                            fields.insert(f.name.clone(), v);
                        }
                    }
                }
                SymVal::Variant(ts_name.clone(), var_name.clone(), fields)
            }
            TypeExpr::Union(_) => SymVal::Unit,
        }
    }

    /// The type of the values in a column, without aliases.
    fn column_ty(&self, table: &str, field: &str) -> Option<TypeExpr> {
        Some(self.types.resolve(self.types.field(table, field)?).clone())
    }

    /// Reads a table cell. Every cell holds a value of the type of its column.
    fn select_cell(
        &mut self,
        table: &str,
        field: &str,
        key: &str,
        human_key: &str,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let ty = self.column_ty(table, field)?;
        let cell = format!("(select {} {key})", state.column(table, field));
        let initial_cell = format!("(select {} {key})", initial_column(table, field));
        let (lo, hi) = match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => ("0", U64_MAX_STR),
            TypeExpr::I64 => (I64_MIN_STR, I64_MAX_STR),
            TypeExpr::Bool => return Some(SymVal::Bool(cell)),
            _ => return Some(SymVal::Opaque(ty)),
        };
        for cell in [&initial_cell, &cell] {
            let domain = format!("(and (>= {cell} {lo}) (<= {cell} {hi}))");
            if !state.assumptions.contains(&domain) {
                state.assumptions.push(domain);
            }
        }
        if ty != TypeExpr::I64 {
            let label = format!("old({table}[{human_key}].{field})");
            if !state.inspect_exprs.iter().any(|(l, _)| l == &label) {
                state.inspect_exprs.push((label, initial_cell));
            }
        }
        Some(SymVal::Int(cell, ty))
    }

    fn havoc_column(&mut self, table: &str, field: &str, prefix: &str, state: &mut SymState) {
        let Some(ty) = self.column_ty(table, field) else {
            return;
        };
        self.fresh_counter += 1;
        let arr = format!("{prefix}!{table}.{field}!{}", self.fresh_counter);
        self.symbols.declare(&arr, column_sort(&ty));
        state
            .tables
            .insert((table.to_string(), field.to_string()), arr);
    }

    /// Forgets what `effects` may have changed.
    fn havoc(&mut self, effects: &Effects, prefix: &str, state: &mut SymState) {
        for name in &effects.vars {
            let Some(old) = state.vars.get(name) else {
                continue;
            };
            let ty = match old.ty() {
                // The variable may hold another variant now.
                TypeExpr::Typestate(typestate, _) => TypeExpr::Named(typestate),
                ty => ty,
            };
            let fresh =
                self.fresh_val_for_type(&format!("{prefix}_{name}"), &ty, &mut state.assumptions);
            state.vars.insert(name.clone(), fresh);
        }
        for (table, field) in &effects.columns {
            self.havoc_column(table, field, prefix, state);
        }
        if effects.runs_handler {
            let tables = self.tables;
            self.untracked(|this| {
                for table in tables.values() {
                    for field in &table.fields {
                        this.havoc_column(&table.name, &field.name, prefix, state);
                    }
                }
            });
        }
    }

    /// Evaluates `then` where `cond` holds and `other` where it does not, and leaves `state`
    /// as either of them does. What one side learned is known only if that side ran.
    fn fork<T, O>(
        &mut self,
        cond: &str,
        state: &mut SymState,
        then: impl FnOnce(&mut Self, &mut SymState) -> Option<T>,
        other: impl FnOnce(&mut Self, &mut SymState) -> Option<O>,
    ) -> Option<(T, O)> {
        let not_cond = format!("(not {cond})");
        let known = state.assumptions.len();
        let (mut then_state, mut other_state) = state.clone().split(cond);

        let then_val = then(self, &mut then_state)?;
        let other_val = other(self, &mut other_state)?;

        for (name, v) in &mut state.vars {
            let (Some(a), Some(b)) = (then_state.vars.remove(name), other_state.vars.remove(name))
            else {
                continue;
            };
            let Some(merged) = self.either(cond, a, b) else {
                self.unsupported_reason = Some(format!(
                    "`{name}` gets values without a common SMT form in two branches"
                ));
                return None;
            };
            *v = merged;
        }
        let columns: BTreeSet<_> = then_state
            .tables
            .keys()
            .chain(other_state.tables.keys())
            .cloned()
            .collect();
        for (table, field) in columns {
            let a = then_state.column(&table, &field);
            let b = other_state.column(&table, &field);
            let merged = if a == b {
                a
            } else {
                let sort = column_sort(&self.column_ty(&table, &field)?);
                self.symbols.short(sort, format!("(ite {cond} {a} {b})"))
            };
            state.tables.insert((table, field), merged);
        }
        for (side, guard) in [(&mut then_state, cond), (&mut other_state, &not_cond)] {
            for learned in side.assumptions.drain(known..) {
                state.assumptions.push(format!("(=> {guard} {learned})"));
            }
            for inspect in side.inspect_exprs.drain(..) {
                if !state.inspect_exprs.contains(&inspect) {
                    state.inspect_exprs.push(inspect);
                }
            }
        }
        Some((then_val, other_val))
    }

    /// The value of a `match` whose earlier arms did not match.
    fn eval_arms(
        &mut self,
        scrutinee: &SymVal,
        arms: &[MatchArm],
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        let (arm, rest) = arms.split_first()?;
        let (pattern_cond, bound) = match (&arm.pattern, scrutinee) {
            (Pattern::Wildcard, _) => (None, None),
            (Pattern::Bind(name), _) => (None, Some(name)),
            (Pattern::Bool(want), SymVal::Bool(b)) => {
                let cond = if *want {
                    b.clone()
                } else {
                    format!("(not {b})")
                };
                (Some(cond), None)
            }
            (Pattern::Int(n), SymVal::Int(s, _)) => (Some(format!("(= {s} {n})")), None),
            (
                Pattern::Variant {
                    typestate,
                    variant,
                    bind,
                },
                SymVal::Variant(ts, held, _),
            ) if typestate == ts => {
                if variant != held {
                    return self.eval_arms(scrutinee, rest, state, initial, check_safety);
                }
                (None, bind.as_ref())
            }
            _ => return None,
        };
        let with_bound = |this: &mut Self, e: &Expr, state: &mut SymState| {
            let depth = state.shadowed.len();
            if let Some(name) = bound {
                state.bind(name, scrutinee.clone());
            }
            let v = this.eval_expr(e, state, initial, check_safety);
            state.leave_scope(depth);
            v
        };
        let cond = match (pattern_cond, &arm.guard) {
            (None, None) => return with_bound(self, &arm.body, state),
            (Some(pattern), None) => pattern,
            (None, Some(guard)) => with_bound(self, guard, state)?.smt_expr()?,
            (Some(pattern), Some(guard)) => {
                let (guard, ()) = self.fork(
                    &pattern,
                    state,
                    |this, state| with_bound(this, guard, state),
                    |_, _| Some(()),
                )?;
                format!("(and {pattern} {})", guard.smt_expr()?)
            }
        };
        if rest.is_empty() {
            // A value that no arm matches is a fault at run time.
            self.obligations.push(Obligation {
                clause_label: format!(
                    "match covers every value: last arm `{}`",
                    fmt::format_pattern(&arm.pattern)
                ),
                fault_kind: "non_exhaustive_match".into(),
                path_conds: state.path_conds.clone(),
                assertion: cond.clone(),
                extra_assumptions: state.assumptions.clone(),
                suggestions: vec!["add a final `_ => ...` arm".into()],
                inspect_exprs: state.inspect_exprs.clone(),
            });
            return with_bound(self, &arm.body, state);
        }
        let (then, other) = self.fork(
            &cond,
            state,
            |this, state| with_bound(this, &arm.body, state),
            |this, state| this.eval_arms(scrutinee, rest, state, initial, check_safety),
        )?;
        self.either(&cond, then, other)
    }

    /// The value of `expr`, of which only the type is known.
    fn fresh_val_of(&mut self, prefix: &str, expr: &Expr, state: &mut SymState) -> Option<SymVal> {
        let ty = self.types.expr_ty(expr, &state.var_tys())?;
        let assumptions = &mut state.assumptions;
        Some(self.untracked(|this| this.fresh_val_for_type(prefix, &ty, assumptions)))
    }

    fn fresh_val_for_type(
        &mut self,
        prefix: &str,
        ty: &TypeExpr,
        assumptions: &mut Vec<String>,
    ) -> SymVal {
        self.fresh_counter += 1;
        let sym_prefix = format!("{}!{}", prefix, self.fresh_counter);
        let mut dummy_inspect = Vec::new();
        self.make_param_val(
            &sym_prefix,
            &sym_prefix,
            ty,
            assumptions,
            &mut dummy_inspect,
        )
    }

    fn eval_call_interprocedural(
        &mut self,
        callee: &str,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        if (callee == "secret" || callee == "taint") && args.len() == 1 {
            return self.eval_expr(&args[0].expr, state, initial, check_safety);
        }
        let callee_fn = self.fns.get(callee)?.clone();
        let mut eval_args = Vec::with_capacity(args.len());
        for (p, a) in callee_fn.params.iter().zip(args) {
            let v = self.eval_expr(&a.expr, state, initial, check_safety)?;
            eval_args.push(self.conform(v, &p.ty));
        }

        // What the callee needs from this call, if that is not an obligation. A call in a contract
        // never runs, so nothing says that its arguments are allowed.
        let mut needs = Vec::new();

        // Verify every refined parameter type at EVERY call site (both contracted and pure inlined)!
        for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
            if let TypeExpr::Named(aname) = &p.ty {
                if let Some(td) = self.refinements.get(aname) {
                    let mut rstate = state.clone();
                    rstate.vars.insert("self".into(), v.clone());
                    let rsnap = rstate.clone();
                    let rsmt = self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)?;
                    if !check_safety {
                        needs.push(rsmt);
                        continue;
                    }
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "refinement `{}` on `{}({})`: {}",
                            aname,
                            callee,
                            p.name,
                            fmt::format_expr(&td.predicate)
                        ),
                        fault_kind: format!("refinement_violated({})", aname),
                        path_conds: state.path_conds.clone(),
                        assertion: rsmt,
                        extra_assumptions: state.assumptions.clone(),
                        suggestions: vec![format!(
                            "ensure `{}` satisfies `{}` before calling `{}`",
                            p.name,
                            fmt::format_expr(&td.predicate),
                            callee
                        )],
                        inspect_exprs: state.inspect_exprs.clone(),
                    });
                }
            }
        }

        // Verify termination measure (`decreases`) on recursive self-calls!
        let mut recursion_ends = false;
        if check_safety && callee == self.cur_fn_name {
            if let (Some(dec_expr), Some(entry_dec)) = (
                self.cur_fn_decreases.clone(),
                self.entry_decreases_smt.clone(),
            ) {
                let mut rec_state = state.clone();
                for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                    rec_state.vars.insert(p.name.clone(), v.clone());
                }
                let rec_snap = rec_state.clone();
                if let Some(dsmt) = self.eval_measure(&dec_expr, &mut rec_state, &rec_snap) {
                    self.obligations.push(Obligation {
                            clause_label: format!(
                                "termination `decreases {}` at recursive call `{}`",
                                fmt::format_expr(&dec_expr),
                                callee
                            ),
                            fault_kind: format!("termination_not_decreasing({})", callee),
                            path_conds: state.path_conds.clone(),
                            assertion: format!(
                                "(and (>= {} 0) (< {} {}))",
                                dsmt, dsmt, entry_dec
                            ),
                            extra_assumptions: state.assumptions.clone(),
                            suggestions: vec![format!(
                                "ensure recursive call to `{}` strictly decreases `{}` while keeping it >= 0",
                                callee,
                                fmt::format_expr(&dec_expr)
                            )],
                            inspect_exprs: state.inspect_exprs.clone(),
                        });
                }
                recursion_ends = true;
            }
        }
        let params = callee_fn.params.iter().map(|p| p.name.clone());
        let entry_vars: BTreeMap<_, _> = params.zip(eval_args).collect();

        // Case 1: Contract-bearing callee -> Modular Hoare-logic verification!
        if !callee_fn.requires.is_empty() || !callee_fn.ensures.is_empty() || recursion_ends {
            let effects = self.effects.of_signature(&callee_fn);
            let mut pre_state = state.enter(entry_vars);

            // 1a. Verify every `requires` precondition of callee at this call site!
            let pre_snap = pre_state.clone();
            for (ridx, req) in callee_fn.requires.iter().enumerate() {
                let rsmt = self.eval_scalar(req, &mut pre_state, &pre_snap, false)?;
                if !check_safety {
                    needs.push(rsmt);
                    continue;
                }
                self.obligations.push(Obligation {
                    clause_label: format!(
                        "call precondition `{}::requires[{}]`: {}",
                        callee,
                        ridx,
                        fmt::format_expr(req)
                    ),
                    fault_kind: format!("callee_precondition_violated({})", callee),
                    path_conds: pre_state.path_conds.clone(),
                    assertion: rsmt,
                    extra_assumptions: pre_state.assumptions.clone(),
                    suggestions: vec![format!(
                        "ensure `{}` holds before calling `{}`",
                        fmt::format_expr(req),
                        callee
                    )],
                    inspect_exprs: pre_state.inspect_exprs.clone(),
                });
            }

            // 1b. Construct post-call symbolic state constrained by callee's `ensures`
            let mut post_state = pre_state.clone();
            let pre_snap = pre_state.clone();
            self.havoc(&effects, &format!("post_{callee}"), &mut post_state);
            self.write_back(&callee_fn.params, args, &post_state, state)?;

            let ret_val = self.fresh_val_for_type(
                &format!("ret_{}", callee),
                &callee_fn.ret_ty,
                &mut post_state.assumptions,
            );
            if let Some(ref bind) = callee_fn.ensures_bind {
                post_state.vars.insert(bind.clone(), ret_val.clone());
            }

            for ens in &callee_fn.ensures {
                let esmt = self.eval_scalar(ens, &mut post_state, &pre_snap, false)?;
                post_state.assumptions.push(if needs.is_empty() {
                    esmt
                } else {
                    format!("(=> (and {}) {esmt})", needs.join(" "))
                });
            }

            for a in post_state.assumptions {
                if !state.assumptions.contains(&a) {
                    state.assumptions.push(a);
                }
            }
            for (k, v) in post_state.tables {
                state.tables.insert(k, v);
            }
            return Some(ret_val);
        }

        // Case 2: Pure contract-less helper -> bounded symbolic inlining
        if self.inline_depth < 4 {
            self.inline_depth += 1;
            let sub_state = state.enter(entry_vars);
            let sub_init = sub_state.clone();
            let mut sub_paths = Vec::new();
            let complete = self.exec_stmts(
                &callee_fn.body.stmts,
                callee_fn.body.tail.as_deref(),
                sub_state,
                &sub_init,
                &mut sub_paths,
            );
            self.inline_depth -= 1;
            complete?;

            if sub_paths.len() == 1 && !sub_paths[0].failed {
                let mut done = sub_paths.remove(0);
                done.leave_scope(0);
                self.write_back(&callee_fn.params, args, &done, state)?;
                state.tables = done.tables;
                state.assumptions = done.assumptions;
                state.inspect_exprs = done.inspect_exprs;
                return done.return_val.map(|v| self.conform(v, &callee_fn.ret_ty));
            }
        }

        self.unsupported_reason = Some(format!(
            "multi-path uncontracted call `{}` requires contract or Tier 2 simulation",
            callee
        ));
        None
    }

    /// Copies the `mut` parameters of a finished call from `done` to the caller's variables.
    fn write_back(
        &mut self,
        params: &[Param],
        args: &[CallArg],
        done: &SymState,
        state: &mut SymState,
    ) -> Option<()> {
        for (p, arg) in params.iter().zip(args) {
            if p.mode != ParamMode::Mut {
                continue;
            }
            let Expr::Var(name, _) = &arg.expr else {
                self.unsupported_reason = Some(format!(
                    "`mut {}` is not a variable",
                    fmt::format_expr(&arg.expr)
                ));
                return None;
            };
            let v = done.vars.get(&p.name)?.clone();
            let v = v.stored_over(state.vars.get(name));
            state.vars.insert(name.clone(), v);
        }
        Some(())
    }

    // A missing translation must invalidate the whole proof, even if other
    // clauses on the same path generated valid obligations.
    fn eval_scalar(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<String> {
        let term = self
            .eval_expr(expr, state, initial, check_safety)?
            .smt_expr();
        if term.is_none() {
            self.unsupported_reason = Some(format!(
                "expected an SMT scalar for `{}`",
                fmt::format_expr(expr)
            ));
        }
        term
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        let value = self.try_eval_expr(expr, state, initial, check_safety);
        let Some(value) = value else {
            if self.unsupported_reason.is_none() {
                self.unsupported_reason = Some(format!(
                    "cannot translate `{}` to SMT",
                    fmt::format_expr(expr)
                ));
            }
            return None;
        };
        // A variable or a field was there before, but any other expression makes a new owner.
        let is_place = matches!(expr, Expr::Var(..) | Expr::FieldAccess { .. });
        if !self.drop_writers.is_empty() && !is_place {
            self.own(&value.ty())?;
        }
        Some(self.short(value))
    }

    /// Notes that the function owns a value of type `ty`. A proof does not follow when values
    /// are dropped, so a `drop` must not change what the proof knows.
    fn own(&mut self, ty: &TypeExpr) -> Option<()> {
        if !mentions_any(ty, self.drop_writers) {
            return Some(());
        }
        self.unsupported_reason = Some(format!(
            "dropping a `{}` can change a table, which needs Tier 2 simulation",
            ty.display()
        ));
        None
    }

    fn try_eval_expr(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        match expr {
            Expr::IntLit(v, _) => {
                let s = if *v < 0 {
                    format!("(- {})", v.unsigned_abs())
                } else {
                    v.to_string()
                };
                let ty = if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                };
                Some(SymVal::Int(s, ty))
            }
            Expr::BoolLit(b, _) => Some(SymVal::Bool(if *b { "true" } else { "false" }.into())),
            Expr::StrLit(_, _) => Some(SymVal::Opaque(TypeExpr::Str)),
            Expr::UnitLit(_) => Some(SymVal::Unit),
            Expr::Hole { .. } => {
                self.unsupported_reason =
                    Some("function contains incomplete typed hole `?`".into());
                None
            }
            Expr::Var(name, _) => state.vars.get(name).cloned(),
            Expr::Old(inner, _) => {
                let mut old_snap = initial.clone();
                let val = self.eval_expr(inner, &mut old_snap, initial, false)?;
                for a in old_snap.assumptions {
                    if !state.assumptions.contains(&a) {
                        state.assumptions.push(a);
                    }
                }
                for ins in old_snap.inspect_exprs {
                    if !state.inspect_exprs.contains(&ins) {
                        state.inspect_exprs.push(ins);
                    }
                }
                Some(val)
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.eval_expr(inner, state, initial, check_safety)?;
                match op {
                    UnaryOp::Not => Some(SymVal::Bool(format!("(not {})", v.smt_expr()?))),
                    UnaryOp::Neg if check_safety && v.is_float_or_str() => {
                        self.fresh_val_of("opaque", expr, state)
                    }
                    UnaryOp::Neg => {
                        let s = v.into_i64().smt_expr()?;
                        let negated = format!("(- {s})");
                        Some(if s.parse::<i64>().is_ok() {
                            SymVal::Int(negated, TypeExpr::I64)
                        } else {
                            self.checked(TypeExpr::I64, negated)
                        })
                    }
                }
            }
            Expr::Binary {
                op: op @ (BinOp::And | BinOp::Or),
                lhs,
                rhs,
                ..
            } => {
                let l = self
                    .eval_expr(lhs, state, initial, check_safety)?
                    .smt_expr()?;
                // The right side runs only if the left one leaves the result open.
                let (name, open) = if *op == BinOp::And {
                    ("and", l.clone())
                } else {
                    ("or", format!("(not {l})"))
                };
                let (r, ()) = self.fork(
                    &open,
                    state,
                    |this, state| this.eval_expr(rhs, state, initial, check_safety),
                    |_, _| Some(()),
                )?;
                Some(SymVal::Bool(format!("({name} {l} {})", r.smt_expr()?)))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let lv = self.eval_expr(lhs, state, initial, check_safety)?;
                let rv = self.eval_expr(rhs, state, initial, check_safety)?;
                // Code can go on with any result. A contract about it is not provable.
                if check_safety && (lv.is_float_or_str() || rv.is_float_or_str()) {
                    return self.fresh_val_of("opaque", expr, state);
                }
                let (lv, rv) = SymVal::same_int_ty(lv, rv);
                let ls = lv.smt_expr()?;
                let rs = rv.smt_expr()?;
                let num_ty = if lv.ty() == TypeExpr::I64 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                match op {
                    BinOp::Add => {
                        let res = format!("(+ {} {})", ls, rs);
                        if check_safety && num_ty == TypeExpr::U64 {
                            self.obligations.push(Obligation {
                                clause_label: format!(
                                    "arithmetic safety: {}",
                                    fmt::format_expr(expr)
                                ),
                                fault_kind: format!("u64_overflow on {}", fmt::format_expr(expr)),
                                path_conds: state.path_conds.clone(),
                                assertion: format!("(<= {} {})", res, U64_MAX_STR),
                                extra_assumptions: state.assumptions.clone(),
                                suggestions: vec![
                                    format!(
                                        "add guard or precondition: {} <= {} - {}",
                                        fmt::format_expr(lhs),
                                        U64_MAX_STR,
                                        fmt::format_expr(rhs)
                                    ),
                                    "or widen type to checked/arbitrary precision arithmetic"
                                        .into(),
                                ],
                                inspect_exprs: state.inspect_exprs.clone(),
                            });
                        }
                        Some(self.checked(num_ty, res))
                    }
                    BinOp::Sub => {
                        let res = format!("(- {} {})", ls, rs);
                        if check_safety && num_ty == TypeExpr::U64 {
                            self.obligations.push(Obligation {
                                clause_label: format!(
                                    "arithmetic safety: {}",
                                    fmt::format_expr(expr)
                                ),
                                fault_kind: format!("u64_underflow on {}", fmt::format_expr(expr)),
                                path_conds: state.path_conds.clone(),
                                assertion: format!("(>= {} 0)", res),
                                extra_assumptions: state.assumptions.clone(),
                                suggestions: vec![format!(
                                    "ensure {} >= {} before subtracting",
                                    fmt::format_expr(lhs),
                                    fmt::format_expr(rhs)
                                )],
                                inspect_exprs: state.inspect_exprs.clone(),
                            });
                        }
                        Some(self.checked(num_ty, res))
                    }
                    BinOp::Mul => {
                        let res = format!("(* {} {})", ls, rs);
                        if check_safety && num_ty == TypeExpr::U64 {
                            self.obligations.push(Obligation {
                                clause_label: format!(
                                    "arithmetic safety: {}",
                                    fmt::format_expr(expr)
                                ),
                                fault_kind: format!("u64_overflow on {}", fmt::format_expr(expr)),
                                path_conds: state.path_conds.clone(),
                                assertion: format!("(<= {} {})", res, U64_MAX_STR),
                                extra_assumptions: state.assumptions.clone(),
                                suggestions: vec![
                                    "bound multiplicands to prevent u64 overflow".into()
                                ],
                                inspect_exprs: state.inspect_exprs.clone(),
                            });
                        }
                        Some(if num_ty == TypeExpr::I64 && !self.in_measure {
                            SymVal::wrapped(num_ty, &res)
                        } else {
                            SymVal::Int(res, num_ty)
                        })
                    }
                    BinOp::WrapAdd => Some(SymVal::wrapped(num_ty, &format!("(+ {ls} {rs})"))),
                    BinOp::WrapSub => Some(SymVal::wrapped(num_ty, &format!("(- {ls} {rs})"))),
                    BinOp::WrapMul => Some(SymVal::wrapped(num_ty, &format!("(* {ls} {rs})"))),
                    BinOp::Div => {
                        if check_safety {
                            self.obligations.push(Obligation {
                                clause_label: format!(
                                    "division safety: {}",
                                    fmt::format_expr(expr)
                                ),
                                fault_kind: format!("div_by_zero on {}", fmt::format_expr(expr)),
                                path_conds: state.path_conds.clone(),
                                assertion: format!("(not (= {} 0))", rs),
                                extra_assumptions: state.assumptions.clone(),
                                suggestions: vec![format!(
                                    "add precondition: {} != 0",
                                    fmt::format_expr(rhs)
                                )],
                                inspect_exprs: state.inspect_exprs.clone(),
                            });
                        }
                        let res = truncating("div", &num_ty, &ls, &rs);
                        Some(self.checked(num_ty, res))
                    }
                    BinOp::Mod => {
                        if check_safety {
                            self.obligations.push(Obligation {
                                clause_label: format!("modulo safety: {}", fmt::format_expr(expr)),
                                fault_kind: format!("mod_by_zero on {}", fmt::format_expr(expr)),
                                path_conds: state.path_conds.clone(),
                                assertion: format!("(not (= {} 0))", rs),
                                extra_assumptions: state.assumptions.clone(),
                                suggestions: vec![format!(
                                    "add precondition: {} != 0",
                                    fmt::format_expr(rhs)
                                )],
                                inspect_exprs: state.inspect_exprs.clone(),
                            });
                        }
                        Some(SymVal::Int(truncating("mod", &num_ty, &ls, &rs), num_ty))
                    }
                    BinOp::Shl => {
                        if let Expr::IntLit(k, _) = rhs.as_ref() {
                            if (0..=60).contains(k) {
                                let factor = 1u64 << (*k as u32);
                                return Some(SymVal::wrapped(
                                    num_ty,
                                    &format!("(* {ls} {factor})"),
                                ));
                            }
                        }
                        None
                    }
                    BinOp::Shr => {
                        if let Expr::IntLit(k, _) = rhs.as_ref() {
                            if (0..=60).contains(k) {
                                let factor = 1u64 << (*k as u32);
                                return Some(SymVal::Int(
                                    format!("(div {} {})", ls, factor),
                                    num_ty,
                                ));
                            }
                        }
                        None
                    }
                    BinOp::BitAnd => {
                        if let Expr::IntLit(mask, _) = rhs.as_ref() {
                            if *mask > 0 && (*mask & (*mask + 1)) == 0 {
                                let bits = format!("(mod {} {})", ls, *mask + 1);
                                return Some(self.checked(num_ty, bits));
                            }
                        }
                        None
                    }
                    BinOp::BitOr | BinOp::BitXor if num_ty == TypeExpr::U64 => {
                        let op = if *op == BinOp::BitOr { "bvor" } else { "bvxor" };
                        Some(SymVal::Int(
                            format!("(bv2int ({op} ((_ int2bv 64) {ls}) ((_ int2bv 64) {rs})))"),
                            num_ty,
                        ))
                    }
                    BinOp::BitOr | BinOp::BitXor => None,
                    BinOp::Eq => Some(SymVal::Bool(format!("(= {} {})", ls, rs))),
                    BinOp::Ne => Some(SymVal::Bool(format!("(not (= {} {}))", ls, rs))),
                    BinOp::Lt => Some(SymVal::Bool(format!("(< {} {})", ls, rs))),
                    BinOp::Le => Some(SymVal::Bool(format!("(<= {} {})", ls, rs))),
                    BinOp::Gt => Some(SymVal::Bool(format!("(> {} {})", ls, rs))),
                    BinOp::Ge => Some(SymVal::Bool(format!("(>= {} {})", ls, rs))),
                    BinOp::And | BinOp::Or => unreachable!("handled by the arm above"),
                }
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                // Handle TableIndex.field directly via SMT Array theory!
                if let Expr::TableIndex { table, key, .. } = inner.as_ref() {
                    if self.tables.contains_key(table) {
                        let kval = self.eval_expr(key, state, initial, check_safety)?;
                        let ksmt = kval.smt_expr()?;
                        let human_key = fmt::format_expr(key);
                        return self.select_cell(table, field, &ksmt, &human_key, state);
                    }
                }
                let base = self.eval_expr(inner, state, initial, check_safety)?;
                match base {
                    SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => {
                        fields.get(field).cloned()
                    }
                    _ => None,
                }
            }
            Expr::StructLit { name, fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    map.insert(k.clone(), self.eval_expr(v, state, initial, check_safety)?);
                }
                self.conform_fields(&mut map, self.structs.get(name).map(|s| &s.fields));
                Some(SymVal::Struct(name.clone(), map))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    map.insert(k.clone(), self.eval_expr(v, state, initial, check_safety)?);
                }
                let declared = self
                    .typestates
                    .get(typestate)
                    .and_then(|ts| ts.variants.iter().find(|v| &v.name == variant));
                self.conform_fields(&mut map, declared.map(|v| &v.fields));
                Some(SymVal::Variant(typestate.clone(), variant.clone(), map))
            }
            Expr::Call { callee, args, .. } => {
                // The callee works on machine integers, also when a measure calls it.
                let in_measure = std::mem::take(&mut self.in_measure);
                let result =
                    self.eval_call_interprocedural(callee, args, state, initial, check_safety);
                self.in_measure = in_measure;
                result
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                for a in args {
                    let _ = self.eval_expr(&a.expr, state, initial, check_safety);
                }
                let receiver_ty = state.vars.get(receiver).map(SymVal::ty);
                let effects =
                    self.effects
                        .of_method_call(receiver, receiver_ty.as_ref(), method, args);
                self.untracked(|this| this.havoc(&effects, method, state));
                self.fresh_val_of(method, expr, state)
            }
            Expr::TableIndex { table, key, .. } if !self.tables.contains_key(table) => {
                self.eval_expr(key, state, initial, check_safety)?;
                self.fresh_val_of("element", expr, state)
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, state, initial, check_safety)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let held = self.eval_expr(scrutinee, state, initial, check_safety)?;
                let v = self.eval_arms(&held, arms, state, initial, check_safety)?;
                if v.ty() != TypeExpr::U64 {
                    return Some(v);
                }
                // An arm that cannot run was not evaluated, but it can make the result `i64`.
                let ty = self.types.match_ty(scrutinee, arms, &state.var_tys())?;
                Some(self.conform(v, &ty))
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                // Only the tails are translated. A statement could return, assign or fail.
                if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
                    return None;
                }
                let c = self
                    .eval_expr(cond, state, initial, check_safety)?
                    .smt_expr()?;
                let (then_tail, else_tail) = (then_blk.tail.as_ref()?, else_blk.tail.as_ref()?);
                let (then, other) = self.fork(
                    &c,
                    state,
                    |this, state| this.eval_expr(then_tail, state, initial, check_safety),
                    |this, state| this.eval_expr(else_tail, state, initial, check_safety),
                )?;
                self.either(&c, then, other)
            }
            _ => {
                self.unsupported_reason = Some(format!(
                    "expression '{}' requires Tier 2 simulation",
                    fmt::format_expr(expr)
                ));
                None
            }
        }
    }

    /// Follows every path from `state` to the end of `stmts` and `tail`. `None` means that a
    /// path could not be translated, and `unsupported_reason` says why: a proof over the other
    /// paths would claim too much.
    fn exec_stmts(
        &mut self,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        state: SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) -> Option<()> {
        if out_paths.len() > 48 {
            self.unsupported_reason = Some("path explosion limit reached (>48 paths)".into());
        }
        if self.unsupported_reason.is_some() {
            return None;
        }
        let mut cur = state;
        let Some((first, rest)) = stmts.split_first() else {
            // An arm with statements can assign, return or fail, so each arm is its own path.
            if let Some(Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            }) = tail
            {
                if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
                    let csmt = self.eval_scalar(cond, &mut cur, initial, true)?;
                    let (then_state, else_state) = cur.split(&csmt);
                    out_paths.extend(self.exec_block(then_blk, then_state, initial)?);
                    out_paths.extend(self.exec_block(else_blk, else_state, initial)?);
                    return Some(());
                }
            }
            cur.return_val = Some(match tail {
                Some(tail) => self.eval_expr(tail, &mut cur, initial, true)?,
                None => SymVal::Unit,
            });
            out_paths.push(cur);
            return Some(());
        };

        match first {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let mut v = self.eval_expr(value, &mut cur, initial, true)?;
                if let Some(ty) = ty {
                    v = self.conform(v, ty);
                }
                if let Some(TypeExpr::Named(aname)) = ty {
                    if let Some(td) = self.refinements.get(aname) {
                        let mut rstate = cur.clone();
                        rstate.vars.insert("self".into(), v.clone());
                        let rsnap = rstate.clone();
                        let rsmt = self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)?;
                        self.obligations.push(Obligation {
                            clause_label: format!(
                                "let refinement `{}: {}`: {}",
                                name,
                                aname,
                                fmt::format_expr(&td.predicate)
                            ),
                            fault_kind: format!("refinement_violated({})", aname),
                            path_conds: cur.path_conds.clone(),
                            assertion: rsmt,
                            extra_assumptions: cur.assumptions.clone(),
                            suggestions: vec![format!(
                                "ensure value assigned to `{}` satisfies `{}`",
                                name,
                                fmt::format_expr(&td.predicate)
                            )],
                            inspect_exprs: cur.inspect_exprs.clone(),
                        });
                    }
                }
                cur.bind(name, v);
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs_val = self.eval_expr(value, &mut cur, initial, true)?;
                match target {
                    LValue::Var(vname, _) => {
                        let old = cur.vars.get(vname);
                        let new_val = match (op, old) {
                            (AssignOp::Assign, Some(old)) => self.conform(rhs_val, &old.ty()),
                            (AssignOp::Assign, None) => rhs_val,
                            (AssignOp::AddAssign | AssignOp::SubAssign, _) => {
                                self.apply_compound_assign(vname, old, *op, &rhs_val, value, &cur)?
                            }
                        };
                        cur.vars.insert(vname.clone(), new_val);
                    }
                    LValue::Field { base, field, .. } => {
                        let label = format!("{}.{}", base, field);
                        let old_field = match cur.vars.get(base) {
                            Some(SymVal::Struct(_, fs)) | Some(SymVal::Variant(_, _, fs)) => {
                                fs.get(field).cloned()
                            }
                            _ => None,
                        };
                        let old = old_field.as_ref();
                        let new_val = match (op, old) {
                            (AssignOp::Assign, Some(old)) => self.conform(rhs_val, &old.ty()),
                            (AssignOp::Assign, None) => rhs_val,
                            (AssignOp::AddAssign | AssignOp::SubAssign, _) => {
                                self.apply_compound_assign(&label, old, *op, &rhs_val, value, &cur)?
                            }
                        };
                        if let Some(SymVal::Struct(_, fs)) | Some(SymVal::Variant(_, _, fs)) =
                            cur.vars.get_mut(base)
                        {
                            fs.insert(field.clone(), new_val);
                        }
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        let ksmt = self.eval_scalar(key, &mut cur, initial, true)?;
                        let human_key = fmt::format_expr(key);
                        let old = self.select_cell(table, field, &ksmt, &human_key, &mut cur)?;
                        let fty = self.column_ty(table, field)?;
                        let label = format!("{table}[{human_key}].{field}");
                        let new_val = match op {
                            AssignOp::Assign => self.conform(rhs_val, &fty),
                            AssignOp::AddAssign | AssignOp::SubAssign => self
                                .apply_compound_assign(
                                    &label,
                                    Some(&old),
                                    *op,
                                    &rhs_val,
                                    value,
                                    &cur,
                                )?,
                        };
                        if let Some(new_smt) = new_val.smt_expr() {
                            let arr = cur.column(table, field);
                            let updated = format!("(store {arr} {ksmt} {new_smt})");
                            let updated = self.symbols.short(column_sort(&fty), updated);
                            cur.tables.insert((table.clone(), field.clone()), updated);
                        }
                    }
                    LValue::Index { index, .. } => {
                        self.eval_expr(index, &mut cur, initial, true)?;
                    }
                }
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
            Stmt::Return { value, .. } => {
                cur.return_val = Some(match value {
                    Some(v) => self.eval_expr(v, &mut cur, initial, true)?,
                    None => SymVal::Unit,
                });
                cur.returned = true;
                out_paths.push(cur);
                Some(())
            }
            Stmt::Fail { .. } => {
                cur.failed = true;
                out_paths.push(cur);
                Some(())
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let csmt = self.eval_scalar(cond, &mut cur, initial, true)?;
                let (then_state, else_state) = cur.split(&csmt);
                for (block, state) in [
                    (Some(then_blk), then_state),
                    (else_blk.as_ref(), else_state),
                ] {
                    let paths = match block {
                        Some(block) => self.exec_block(block, state, initial)?,
                        None => vec![state],
                    };
                    for path in paths {
                        if path.has_left() {
                            out_paths.push(path);
                        } else {
                            self.exec_stmts(rest, tail, path, initial, out_paths)?;
                        }
                    }
                }
                Some(())
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                if invariants.is_empty() && decreases.is_none() {
                    self.unsupported_reason = Some(
                        "loop without `invariant { ... }` or `decreases` deferred to Tier 2 Deterministic Simulation"
                            .into(),
                    );
                    return None;
                }
                // Inductive Hoare Logic Loop Verification + Z3 Termination Proof (`decreases`)!
                for (iidx, inv) in invariants.iter().enumerate() {
                    if let Some(ismt) = self.eval_scalar(inv, &mut cur, initial, false) {
                        self.obligations.push(Obligation {
                            clause_label: format!(
                                "loop invariant base[{}]: {}",
                                iidx,
                                fmt::format_expr(inv)
                            ),
                            fault_kind: "loop_invariant_entry_violated".into(),
                            path_conds: cur.path_conds.clone(),
                            assertion: ismt,
                            extra_assumptions: cur.assumptions.clone(),
                            suggestions: vec![
                                "ensure loop invariant holds before entering the loop".into(),
                            ],
                            inspect_exprs: cur.inspect_exprs.clone(),
                        });
                    }
                }

                let effects = self.effects.of_loop(cond, body);
                let mut ind_state = cur.clone();
                self.havoc(&effects, "inv", &mut ind_state);
                for inv in invariants {
                    if let Some(ismt) = self.eval_scalar(inv, &mut ind_state, initial, false) {
                        ind_state.assumptions.push(ismt);
                    }
                }
                if let Some(csmt) = self.eval_scalar(cond, &mut ind_state, initial, true) {
                    ind_state.path_conds.push(csmt);
                }

                // Evaluate loop termination measure BEFORE body execution!
                let dec_before_smt = decreases.as_ref().and_then(|dec| {
                    let mut ds = ind_state.clone();
                    let snap = ds.clone();
                    self.eval_measure(dec, &mut ds, &snap)
                });

                for mut sp in self.exec_block(body, ind_state, initial)? {
                    if sp.has_left() {
                        out_paths.push(sp);
                        continue;
                    }
                    if let (Some(dec), Some(ref before_smt)) = (decreases.as_ref(), &dec_before_smt)
                    {
                        if let Some(after_smt) = self.eval_measure(dec, &mut sp, initial) {
                            self.obligations.push(Obligation {
                                clause_label: format!(
                                    "loop termination `decreases {}`",
                                    fmt::format_expr(dec)
                                ),
                                fault_kind: "loop_termination_not_decreasing".into(),
                                path_conds: sp.path_conds.clone(),
                                assertion: format!(
                                    "(and (>= {} 0) (>= {} 0) (< {} {}))",
                                    before_smt, after_smt, after_smt, before_smt
                                ),
                                extra_assumptions: sp.assumptions.clone(),
                                suggestions: vec![format!(
                                    "ensure every loop iteration strictly decreases `{}`",
                                    fmt::format_expr(dec)
                                )],
                                inspect_exprs: sp.inspect_exprs.clone(),
                            });
                        }
                    }
                    for (iidx, inv) in invariants.iter().enumerate() {
                        if let Some(ismt) = self.eval_scalar(inv, &mut sp, initial, false) {
                            self.obligations.push(Obligation {
                                    clause_label: format!(
                                        "loop invariant step[{}]: {}",
                                        iidx,
                                        fmt::format_expr(inv)
                                    ),
                                    fault_kind: "loop_invariant_not_preserved".into(),
                                    path_conds: sp.path_conds.clone(),
                                    assertion: ismt,
                                    extra_assumptions: sp.assumptions.clone(),
                                    suggestions: vec![
                                        "strengthen or correct loop invariant so one iteration preserves it".into(),
                                    ],
                                    inspect_exprs: sp.inspect_exprs.clone(),
                                });
                        }
                    }
                }

                let mut post_loop = cur;
                self.havoc(&effects, "postloop", &mut post_loop);
                for inv in invariants {
                    if let Some(ismt) = self.eval_scalar(inv, &mut post_loop, initial, false) {
                        post_loop.assumptions.push(ismt);
                    }
                }
                if let Some(csmt) = self.eval_scalar(cond, &mut post_loop, initial, false) {
                    post_loop.path_conds.push(format!("(not {})", csmt));
                }
                self.exec_stmts(rest, tail, post_loop, initial, out_paths)
            }
            Stmt::ForRange { .. }
            | Stmt::ForIn { .. }
            | Stmt::ParFor { .. }
            | Stmt::Parallel { .. }
            | Stmt::Spawn { .. }
            | Stmt::Arena { .. } => {
                self.unsupported_reason = Some(
                    "loop/parallel block verification deferred to Tier 0 race-freedom + Tier 2 Simulation"
                        .into(),
                );
                None
            }
            Stmt::ExprStmt { expr, .. } => {
                self.eval_expr(expr, &mut cur, initial, true)?;
                self.exec_stmts(rest, tail, cur, initial, out_paths)
            }
        }
    }

    /// Runs a nested block, including its tail, and ends its scope. The value of the tail is
    /// the `return_val` of a path that has not left the function.
    fn exec_block(
        &mut self,
        block: &Block,
        state: SymState,
        initial: &SymState,
    ) -> Option<Vec<SymState>> {
        let depth = state.shadowed.len();
        let mut paths = Vec::new();
        self.exec_stmts(
            &block.stmts,
            block.tail.as_deref(),
            state,
            initial,
            &mut paths,
        )?;
        for path in paths.iter_mut().filter(|p| !p.has_left()) {
            path.leave_scope(depth);
        }
        Some(paths)
    }

    fn apply_compound_assign(
        &mut self,
        lhs_label: &str,
        old_val: Option<&SymVal>,
        op: AssignOp,
        rhs_val: &SymVal,
        rhs_expr: &Expr,
        state: &SymState,
    ) -> Option<SymVal> {
        let ty = old_val.map_or(TypeExpr::Unit, SymVal::ty);
        let rhs_val = if ty == TypeExpr::I64 {
            rhs_val.clone().into_i64()
        } else {
            rhs_val.clone()
        };
        let (Some(ls), Some(rs)) = (old_val.and_then(SymVal::smt_expr), rhs_val.smt_expr()) else {
            self.unsupported_reason = Some(format!(
                "cannot translate `{lhs_label} {} {}` to SMT",
                op.as_str(),
                fmt::format_expr(rhs_expr)
            ));
            return None;
        };
        match op {
            AssignOp::AddAssign => {
                let res = format!("(+ {} {})", ls, rs);
                if ty == TypeExpr::U64 {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "arithmetic safety: {} += {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        fault_kind: format!(
                            "u64_overflow on {} += {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        path_conds: state.path_conds.clone(),
                        assertion: format!("(<= {} {})", res, U64_MAX_STR),
                        extra_assumptions: state.assumptions.clone(),
                        suggestions: vec![
                            format!(
                                "add guard: {} <= {} - {}",
                                lhs_label,
                                U64_MAX_STR,
                                fmt::format_expr(rhs_expr)
                            ),
                            "or add precondition to `requires { ... }`".into(),
                        ],
                        inspect_exprs: state.inspect_exprs.clone(),
                    });
                }
                let sum = self.checked(ty, res);
                Some(self.short(sum))
            }
            AssignOp::SubAssign => {
                let res = format!("(- {} {})", ls, rs);
                if ty == TypeExpr::U64 {
                    self.obligations.push(Obligation {
                        clause_label: format!(
                            "arithmetic safety: {} -= {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        fault_kind: format!(
                            "u64_underflow on {} -= {}",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        ),
                        path_conds: state.path_conds.clone(),
                        assertion: format!("(>= {} 0)", res),
                        extra_assumptions: state.assumptions.clone(),
                        suggestions: vec![format!(
                            "add guard: {} >= {} before subtracting",
                            lhs_label,
                            fmt::format_expr(rhs_expr)
                        )],
                        inspect_exprs: state.inspect_exprs.clone(),
                    });
                }
                let difference = self.checked(ty, res);
                Some(self.short(difference))
            }
            AssignOp::Assign => Some(rhs_val),
        }
    }
}

/// `m` with every generic struct and enum replaced by its instances. A proof needs the
/// declared type of each field.
pub(crate) fn with_concrete_types(m: &Module) -> Cow<'_, Module> {
    if !crate::opt::generic_types::has_generic_adts(m) {
        return Cow::Borrowed(m);
    }
    let mut concrete = m.clone();
    monomorphize_generic_fns(&mut concrete, OnUnknownType::KeepCall);
    crate::opt::generic_types::monomorphize_generic_types(&mut concrete);
    Cow::Owned(concrete)
}

pub fn verify_module(m: &Module) -> Vec<FnVerification> {
    let m = &*with_concrete_types(m);
    let defs = Definitions::new(m);
    let fn_list: Vec<&FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some(f),
            _ => None,
        })
        .collect();

    let contract_fns = fn_list
        .iter()
        .filter(|f| fn_has_smt_obligations(f, &defs.refinements, &defs.fns))
        .count();

    // Parallel multi-core Z3 verification via `std::thread::scope` (zero external crates!)
    let workers = match contract_fns {
        0 => return fn_list.iter().map(|f| defs.verify(f)).collect(),
        1 => 1,
        _ => z3_pool::recommended_parallelism().min(fn_list.len()),
    };
    let chunk_size = fn_list.len().div_ceil(workers);
    let mut results = vec![None; fn_list.len()];
    let defs = &defs;

    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for (chunk_idx, chunk) in fn_list.chunks(chunk_size).enumerate() {
            let base = chunk_idx * chunk_size;
            handles.push(spawn_prover(s, move || {
                let mut local = Vec::with_capacity(chunk.len());
                for (off, f) in chunk.iter().enumerate() {
                    local.push((base + off, defs.verify(f)));
                }
                local
            }));
        }
        for h in handles {
            for (idx, v) in h.join().expect("verification worker failed") {
                results[idx] = Some(v);
            }
        }
    });

    results
        .into_iter()
        .map(|v| v.expect("missing verification result"))
        .collect()
}

/// A thread that can prove long functions. A proof recurses once per statement, and the default
/// stack of a thread ends after less than a thousand.
pub(super) fn spawn_prover<'scope, T: Send + 'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    prove: impl FnOnce() -> T + Send + 'scope,
) -> std::thread::ScopedJoinHandle<'scope, T> {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn_scoped(scope, prove)
        .expect("cannot start a verification worker")
}

fn block_has_loop_contract(blk: &Block) -> bool {
    for s in &blk.stmts {
        match s {
            Stmt::While {
                invariants,
                decreases,
                ..
            } if !invariants.is_empty() || decreases.is_some() => return true,
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. }
                if block_has_loop_contract(body) =>
            {
                return true;
            }
            Stmt::If {
                then_blk, else_blk, ..
            } if block_has_loop_contract(then_blk)
                || else_blk.as_ref().is_some_and(block_has_loop_contract) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn fn_has_smt_obligations(
    f: &FnDef,
    refinements: &BTreeMap<String, RefinementTypeDef>,
    fns: &BTreeMap<String, FnDef>,
) -> bool {
    if !f.requires.is_empty()
        || !f.ensures.is_empty()
        || f.decreases.is_some()
        || block_has_loop_contract(&f.body)
    {
        return true;
    }
    if refinements.is_empty() {
        return false;
    }
    let is_ref = |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if refinements.contains_key(n));
    if is_ref(&f.ret_ty) || f.params.iter().any(|p| is_ref(&p.ty)) {
        return true;
    }
    fn block_uses_refinement(
        blk: &Block,
        refinements: &BTreeMap<String, RefinementTypeDef>,
        fns: &BTreeMap<String, FnDef>,
    ) -> bool {
        let is_ref =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if refinements.contains_key(n));
        fn expr_calls_refined(
            e: &Expr,
            refinements: &BTreeMap<String, RefinementTypeDef>,
            fns: &BTreeMap<String, FnDef>,
        ) -> bool {
            match e {
                Expr::Call { callee, args, .. } => {
                    if let Some(cf) = fns.get(callee) {
                        if cf.params.iter().any(
                            |p| matches!(&p.ty, TypeExpr::Named(n) if refinements.contains_key(n)),
                        ) {
                            return true;
                        }
                    }
                    args.iter()
                        .any(|a| expr_calls_refined(&a.expr, refinements, fns))
                }
                Expr::Binary { lhs, rhs, .. } => {
                    expr_calls_refined(lhs, refinements, fns)
                        || expr_calls_refined(rhs, refinements, fns)
                }
                Expr::IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    expr_calls_refined(cond, refinements, fns)
                        || block_uses_refinement(then_blk, refinements, fns)
                        || block_uses_refinement(else_blk, refinements, fns)
                }
                _ => false,
            }
        }
        for s in &blk.stmts {
            match s {
                Stmt::Let { ty: Some(t), .. } if is_ref(t) => return true,
                Stmt::Let { value, .. }
                | Stmt::Assign { value, .. }
                | Stmt::ExprStmt { expr: value, .. } => {
                    if expr_calls_refined(value, refinements, fns) {
                        return true;
                    }
                }
                Stmt::Return { value: Some(v), .. } => {
                    if expr_calls_refined(v, refinements, fns) {
                        return true;
                    }
                }
                Stmt::If {
                    then_blk, else_blk, ..
                } if block_uses_refinement(then_blk, refinements, fns)
                    || else_blk
                        .as_ref()
                        .is_some_and(|e| block_uses_refinement(e, refinements, fns)) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        blk.tail
            .as_deref()
            .is_some_and(|t| expr_calls_refined(t, refinements, fns))
    }
    block_uses_refinement(&f.body, refinements, fns)
}

/// Checks one function. It copies the whole module's definitions, so a loop over functions
/// must share one `Definitions` instead.
pub fn verify_single_fn(m: &Module, fn_name: &str) -> Option<FnVerification> {
    let defs = Definitions::new(m);
    Some(defs.verify(defs.fns.get(fn_name)?))
}

/// The definitions a proof can use.
pub(crate) struct Definitions {
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    fns: BTreeMap<String, FnDef>,
    refinements: BTreeMap<String, RefinementTypeDef>,
    types: DeclaredTypes,
    method_effects: MethodTable,
    /// The types whose `drop`, or that of something they hold, can change a table.
    drop_writers: BTreeSet<String>,
}

/// Whether one of `names` occurs in `ty`, also as an argument: `S` in `Vec<S>`.
fn mentions_any(ty: &TypeExpr, names: &BTreeSet<String>) -> bool {
    let is_part_of_name = |c: char| c.is_alphanumeric() || c == '_';
    ty.display()
        .split(|c| !is_part_of_name(c))
        .any(|name| names.contains(name))
}

impl Definitions {
    pub(crate) fn new(m: &Module) -> Self {
        let mut defs = Self {
            structs: BTreeMap::new(),
            tables: BTreeMap::new(),
            typestates: BTreeMap::new(),
            fns: BTreeMap::new(),
            refinements: BTreeMap::new(),
            types: DeclaredTypes::of(m),
            method_effects: BTreeMap::new(),
            drop_writers: BTreeSet::new(),
        };
        for item in &m.items {
            match item {
                Item::Struct(s) => {
                    defs.structs.insert(s.name.clone(), s.clone());
                }
                Item::Table(t) => {
                    defs.tables.insert(t.name.clone(), t.clone());
                }
                Item::Typestate(ts) => {
                    defs.typestates.insert(ts.name.clone(), ts.clone());
                }
                Item::Fn(f) => {
                    defs.fns.insert(f.name.clone(), f.clone());
                }
                Item::TypeAlias(td) => {
                    defs.refinements.insert(td.name.clone(), td.clone());
                }
                Item::Impl(i) => {
                    let owner = base_name(&i.target_ty);
                    for f in &i.methods {
                        let key = (owner.to_string(), f.name.clone());
                        defs.method_effects.entry(key).or_default().include(f);
                    }
                }
                Item::Effect(_) | Item::ExternFn(_) | Item::Test(_) | Item::Trait(_) => {}
            }
        }
        defs.drop_writers = defs.drop_writers(m);
        defs
    }

    fn drop_writers(&self, m: &Module) -> BTreeSet<String> {
        let writes = |f: &FnDef| {
            let mut uses = f.uses.iter();
            uses.any(|name| self.tables.contains_key(name) || self.types.is_effect(name))
        };
        let mut writers = BTreeSet::new();
        for item in &m.items {
            if let Item::Impl(i) = item {
                if i.trait_name == "Drop" && i.methods.iter().any(writes) {
                    writers.insert(base_name(&i.target_ty).to_string());
                }
            }
        }
        // Nothing owns a writer if there is none.
        while !writers.is_empty() {
            let known = writers.len();
            let holds_writer = |f: &FieldDef| mentions_any(&f.ty, &writers);
            let structs = self.structs.values();
            let structs = structs.filter(|s| s.fields.iter().any(holds_writer));
            let enums = self.typestates.values();
            let enums = enums.filter(|t| {
                let mut fields = t.variants.iter().flat_map(|v| &v.fields);
                fields.any(holds_writer)
            });
            let holders: Vec<_> = structs
                .map(|s| s.name.clone())
                .chain(enums.map(|t| t.name.clone()))
                .collect();
            writers.extend(holders);
            if writers.len() == known {
                break;
            }
        }
        writers
    }

    pub(crate) fn verify(&self, f: &FnDef) -> FnVerification {
        verify_fn(f, self)
    }
}

fn verify_fn(f: &FnDef, defs: &Definitions) -> FnVerification {
    let Definitions {
        structs,
        tables,
        typestates,
        fns,
        refinements,
        types,
        method_effects,
        drop_writers,
    } = defs;
    if !fn_has_smt_obligations(f, refinements, fns) {
        return FnVerification {
            fn_name: f.name.clone(),
            status: VerifyStatus::Unchecked,
            obligations_checked: 0,
            obligations_proven: 0,
            counterexample: None,
            note: Some("no requires/ensures contract declared".into()),
        };
    }

    let mut builder = SmtBuilder {
        structs,
        tables,
        typestates,
        fns,
        refinements,
        types,
        effects: EffectScan {
            fns,
            tables,
            methods: method_effects,
            types,
        },
        drop_writers,
        symbols: Symbols::default(),
        fresh_counter: 0,
        inline_depth: 0,
        obligations: Vec::new(),
        unsupported_reason: None,
        cur_fn_name: f.name.clone(),
        cur_fn_decreases: f.decreases.clone(),
        entry_decreases_smt: None,
        in_measure: false,
    };

    for table in tables.values() {
        for field in &table.fields {
            if let Some(ty) = builder.column_ty(&table.name, &field.name) {
                let column = initial_column(&table.name, &field.name);
                builder.symbols.declare(&column, column_sort(&ty));
            }
        }
    }

    let mut init_state = SymState::default();

    for p in &f.params {
        if p.mode == ParamMode::Take {
            // On `None` the reason is in `unsupported_reason`.
            let _ = builder.own(&p.ty);
        }
        let mut assump = Vec::new();
        let mut insp = Vec::new();
        let v = builder.make_param_val(&p.name, &p.name, &p.ty, &mut assump, &mut insp);
        init_state.vars.insert(p.name.clone(), v.clone());
        init_state.assumptions.extend(assump);
        init_state.inspect_exprs.extend(insp);
        // Automatically assume refinement predicate for refined parameter types!
        if let TypeExpr::Named(aname) = &p.ty {
            if let Some(td) = refinements.get(aname) {
                let mut rstate = init_state.clone();
                rstate.vars.insert("self".into(), v);
                let rsnap = rstate.clone();
                if let Some(s) = builder.eval_scalar(&td.predicate, &mut rstate, &rsnap, false) {
                    init_state.assumptions.push(s);
                }
            }
        }
    }

    // Encode `requires` as assumptions
    let req_snap = init_state.clone();
    for req in &f.requires {
        if let Some(s) = builder.eval_scalar(req, &mut init_state, &req_snap, false) {
            init_state.assumptions.push(s);
        }
    }

    // Encode `decreases` entry measure & non-negativity proof obligation!
    if let Some(ref dec) = f.decreases {
        let dec_snap = init_state.clone();
        if let Some(dsmt) = builder.eval_measure(dec, &mut init_state, &dec_snap) {
            builder.obligations.push(Obligation {
                clause_label: format!(
                    "termination entry `decreases {} >= 0`",
                    fmt::format_expr(dec)
                ),
                fault_kind: "termination_measure_negative".into(),
                path_conds: Vec::new(),
                assertion: format!("(>= {} 0)", dsmt),
                extra_assumptions: init_state.assumptions.clone(),
                suggestions: vec![format!(
                    "ensure `{}` is non-negative on entry",
                    fmt::format_expr(dec)
                )],
                inspect_exprs: init_state.inspect_exprs.clone(),
            });
            builder.entry_decreases_smt = Some(dsmt);
        }
    }

    let initial_snapshot = init_state.clone();
    let mut completed_paths = Vec::new();
    let complete = builder.exec_stmts(
        &f.body.stmts,
        f.body.tail.as_deref(),
        init_state,
        &initial_snapshot,
        &mut completed_paths,
    );
    if complete.is_none() && builder.unsupported_reason.is_none() {
        builder.unsupported_reason = Some("a statement has no SMT form".into());
    }

    let fallback = |reason| FnVerification {
        fn_name: f.name.clone(),
        status: VerifyStatus::FallbackSim,
        obligations_checked: 0,
        obligations_proven: 0,
        counterexample: None,
        note: Some(reason),
    };
    if let Some(reason) = builder.unsupported_reason {
        return fallback(reason);
    }

    // Add postcondition (`ensures`) obligations for every normal completed path
    for path in &completed_paths {
        if path.failed {
            continue;
        }
        let mut post_state = path.clone();
        // A contract names the parameters, also where the body hid one behind a `let`.
        post_state.leave_scope(0);
        let return_val = path
            .return_val
            .clone()
            .map(|v| builder.conform(v, &f.ret_ty));
        if let (Some(ref bind), Some(ref rv)) = (&f.ensures_bind, &return_val) {
            post_state.vars.insert(bind.clone(), rv.clone());
        }
        for (idx, ens) in f.ensures.iter().enumerate() {
            if let Some(esmt) = builder.eval_scalar(ens, &mut post_state, &initial_snapshot, false)
            {
                builder.obligations.push(Obligation {
                        clause_label: format!("ensures[{}]: {}", idx, fmt::format_expr(ens)),
                        fault_kind: "postcondition_violated".into(),
                        path_conds: post_state.path_conds.clone(),
                        assertion: esmt,
                        extra_assumptions: post_state.assumptions.clone(),
                        suggestions: vec![
                            "update function implementation so the ensures postcondition holds on all paths".into(),
                            "or strengthen `requires { ... }` preconditions if edge inputs are disallowed".into(),
                        ],
                        inspect_exprs: post_state.inspect_exprs.clone(),
                    });
            }
        }
        // Automatically verify return refinement type predicate on every normal return path!
        if let (TypeExpr::Named(aname), Some(ref rv)) = (&f.ret_ty, &return_val) {
            if let Some(td) = refinements.get(aname) {
                let mut rstate = post_state.clone();
                rstate.vars.insert("self".into(), rv.clone());
                if let Some(esmt) =
                    builder.eval_scalar(&td.predicate, &mut rstate, &initial_snapshot, false)
                {
                    builder.obligations.push(Obligation {
                        clause_label: format!(
                            "return refinement `{}`: {}",
                            aname,
                            fmt::format_expr(&td.predicate)
                        ),
                        fault_kind: format!("refinement_violated({})", aname),
                        path_conds: post_state.path_conds.clone(),
                        assertion: esmt,
                        extra_assumptions: post_state.assumptions.clone(),
                        suggestions: vec![format!(
                            "ensure returned value always satisfies `{}`",
                            fmt::format_expr(&td.predicate)
                        )],
                        inspect_exprs: post_state.inspect_exprs.clone(),
                    });
                }
            }
        }
    }

    if let Some(reason) = builder.unsupported_reason {
        return fallback(reason);
    }
    let total = builder.obligations.len();
    if completed_paths.is_empty() {
        return fallback("no complete symbolic paths".into());
    }
    // Parameter refinements and requires are assumptions here, obligations at the caller.
    if total == 0 {
        return FnVerification {
            fn_name: f.name.clone(),
            status: VerifyStatus::Unchecked,
            obligations_checked: 0,
            obligations_proven: 0,
            counterexample: None,
            note: Some("no local proof obligations".into()),
        };
    }
    let mut proven = 0usize;

    for ob in &builder.obligations {
        match check_obligation_with_z3(&builder.symbols, ob) {
            Z3Outcome::Unsat => {
                proven += 1;
            }
            Z3Outcome::Sat(_) if builder.symbols.depends_on_untracked(ob) => {
                return FnVerification {
                    fn_name: f.name.clone(),
                    status: VerifyStatus::FallbackSim,
                    obligations_checked: total,
                    obligations_proven: proven,
                    counterexample: None,
                    note: Some(format!(
                        "`{}` depends on a value that a proof does not follow, such as the result \
                         of a method or an element of a container; falling back to Tier 2 simulation",
                        ob.clause_label
                    )),
                };
            }
            Z3Outcome::Sat(model) => {
                return FnVerification {
                    fn_name: f.name.clone(),
                    status: VerifyStatus::ProofFailed,
                    obligations_checked: total,
                    obligations_proven: proven,
                    counterexample: Some(Counterexample {
                        violated_clause: ob.clause_label.clone(),
                        fault: ob.fault_kind.clone(),
                        values: model,
                        suggested_constraints: ob.suggestions.clone(),
                    }),
                    note: None,
                };
            }
            Z3Outcome::Unknown(reason) => {
                return FnVerification {
                    fn_name: f.name.clone(),
                    status: VerifyStatus::FallbackSim,
                    obligations_checked: total,
                    obligations_proven: proven,
                    counterexample: None,
                    note: Some(format!(
                        "SMT solver returned unknown ({}); falling back to Tier 2 simulation",
                        reason
                    )),
                };
            }
        }
    }

    FnVerification {
        fn_name: f.name.clone(),
        status: VerifyStatus::Proven,
        obligations_checked: total,
        obligations_proven: proven,
        counterexample: None,
        note: Some(format!(
            "all {} SMT obligations mathematically proven",
            total
        )),
    }
}

enum Z3Outcome {
    Unsat,
    Sat(BTreeMap<String, String>),
    Unknown(String),
}

fn check_obligation_with_z3(symbols: &Symbols, ob: &Obligation) -> Z3Outcome {
    let mut script = String::new();
    script.push_str("(set-option :produce-models true)\n");
    script.push_str("(set-option :rlimit 5000000)\n");
    let terms = (ob.extra_assumptions.iter().chain(&ob.path_conds))
        .chain([&ob.assertion])
        .chain(ob.inspect_exprs.iter().map(|(_, term)| term));
    // A symbol comes after those in its own term.
    for i in symbols.reached_by(terms) {
        let Symbol {
            name, sort, term, ..
        } = &symbols.list[i];
        script.push_str(&match term {
            Some(term) => format!("(define-fun {name} () {sort} {term})\n"),
            None => format!("(declare-const {name} {sort})\n"),
        });
    }
    for a in &ob.extra_assumptions {
        script.push_str(&format!("(assert {})\n", a));
    }
    for pc in &ob.path_conds {
        script.push_str(&format!("(assert {})\n", pc));
    }
    // Check negation of the obligation: UNSAT => Proven! SAT => Counterexample found!
    script.push_str(&format!("(assert (not {}))\n", ob.assertion));
    script.push_str("(check-sat)\n");
    let gv_cmd = if !ob.inspect_exprs.is_empty() {
        let exprs: Vec<&str> = ob.inspect_exprs.iter().map(|(_, e)| e.as_str()).collect();
        Some(format!("(get-value ({}))\n", exprs.join(" ")))
    } else {
        None
    };

    match z3_pool::query_z3(&script, gv_cmd.as_deref()) {
        Ok(reply) => match reply.status.as_str() {
            "unsat" => Z3Outcome::Unsat,
            "sat" => {
                let vals = parse_z3_get_value(&reply.model_raw, &ob.inspect_exprs);
                Z3Outcome::Sat(vals)
            }
            other => Z3Outcome::Unknown(other.to_string()),
        },
        Err(e) => Z3Outcome::Unknown(e),
    }
}

fn parse_z3_get_value(raw: &str, inspect: &[(String, String)]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    // Parse top-level `( (expr val) (expr val) ... )`
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);

    let mut pairs = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(st) = start {
                        pairs.push(&inner[st + 1..i]);
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }

    for (idx, pair) in pairs.iter().enumerate() {
        if let Some((label, expr_smt)) = inspect.get(idx) {
            let val_raw = pair
                .trim()
                .strip_prefix(expr_smt.as_str())
                .unwrap_or(pair)
                .trim();
            // Clean negative numbers like `(- 5)` -> `-5`
            let cleaned = if let Some(neg) = val_raw
                .strip_prefix("(- ")
                .and_then(|s| s.strip_suffix(')'))
            {
                format!("-{}", neg.trim())
            } else {
                val_raw.to_string()
            };
            map.insert(label.clone(), cleaned);
        }
    }
    map
}
