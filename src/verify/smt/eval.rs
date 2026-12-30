//! Symbolic expression, contract, and interprocedural call evaluation for SMT proofs.

use super::*;
use crate::verify::expr_ty::{tracked_map_val_ty, view_receiver};

pub(super) fn u64_domain(term: &str) -> String {
    format!("(and (>= {term} 0) (<= {term} {U64_MAX_STR}))")
}

pub(super) fn i64_domain(term: &str) -> String {
    format!("(and (>= {term} {I64_MIN_STR}) (<= {term} {I64_MAX_STR}))")
}

pub(super) struct SmtBuilder<'a> {
    pub(super) structs: &'a BTreeMap<String, StructDef>,
    pub(super) tables: &'a BTreeMap<String, TableDef>,
    pub(super) typestates: &'a BTreeMap<String, TypestateDef>,
    pub(super) fns: &'a BTreeMap<String, FnDef>,
    pub(super) refinements: &'a BTreeMap<String, RefinementTypeDef>,
    pub(super) types: &'a DeclaredTypes,
    pub(super) effects: EffectScan<'a>,
    pub(super) call_graph: &'a CallGraph,
    pub(super) drop_writers: &'a BTreeSet<String>,
    pub(super) symbols: Symbols,
    pub(super) fresh_counter: usize,
    pub(super) inline_depth: usize,
    pub(super) expanding_enums: BTreeSet<String>,
    /// The functions of which a condition is being evaluated, outermost first.
    pub(super) conditions_of: Vec<String>,
    pub(super) obligations: Vec<Obligation>,
    pub(super) unsupported_reason: Option<String>,
    pub(super) cur_fn_name: String,
    pub(super) cur_fn_ret_ty: TypeExpr,
    pub(super) cur_fn_decreases: Option<Expr>,
    pub(super) entry_decreases_smt: Option<String>,
    pub(super) in_measure: bool,
}

impl<'a> SmtBuilder<'a> {
    /// Marks every constant that `make` creates as untracked.
    pub(super) fn untracked<T>(&mut self, make: impl FnOnce(&mut Self) -> T) -> T {
        let first = self.symbols.list.len();
        let made = make(self);
        for symbol in &mut self.symbols.list[first..] {
            symbol.untracked = true;
        }
        made
    }

    pub(super) fn short(&mut self, v: SymVal) -> SymVal {
        match v {
            SymVal::Int(s, ty) => SymVal::Int(self.symbols.short("Int", s), ty),
            SymVal::Bool(s) => SymVal::Bool(self.symbols.short("Bool", s)),
            SymVal::Float(s) => SymVal::Float(self.symbols.short(fp::SORT, s)),
            SymVal::Vec {
                arr,
                len,
                ty_name,
                elem_ty,
            } => SymVal::Vec {
                arr: if elem_ty == TypeExpr::U64 && !arr.is_empty() {
                    self.symbols.short("(Array Int Int)", arr)
                } else {
                    arr
                },
                len: self.symbols.short("Int", len),
                ty_name,
                elem_ty,
            },
            SymVal::Map {
                vals,
                has,
                len,
                ty_name,
                val_ty,
            } => SymVal::Map {
                vals: self.symbols.short("(Array Int Int)", vals),
                has: self.symbols.short("(Array Int Bool)", has),
                len: self.symbols.short("Int", len),
                ty_name,
                val_ty,
            },
            v => v,
        }
    }

    /// The value that is `then` if `cond` holds, else `other`. `None` if no term can say so.
    pub(super) fn either(&mut self, cond: &str, then: SymVal, other: SymVal) -> Option<SymVal> {
        if then == other {
            return Some(then);
        }
        let ite = |a: &str, b: &str| format!("(ite {cond} {a} {b})");
        Some(match SymVal::same_int_ty(then, other) {
            (SymVal::Int(a, ty), SymVal::Int(b, _)) => self.short(SymVal::Int(ite(&a, &b), ty)),
            (SymVal::Bool(a), SymVal::Bool(b)) => self.short(SymVal::Bool(ite(&a, &b))),
            (SymVal::Float(a), SymVal::Float(b)) => self.short(SymVal::Float(ite(&a, &b))),
            (SymVal::Struct(n, a), SymVal::Struct(m, b)) if n == m => {
                SymVal::Struct(n, self.either_fields(cond, a, b)?)
            }
            (SymVal::Variant(ts, v, a), SymVal::Variant(us, w, b)) if ts == us && v == w => {
                SymVal::Variant(ts, v, self.either_fields(cond, a, b)?)
            }
            (a @ (SymVal::Variant(..) | SymVal::Variants(..)), b) => {
                self.join_variants(cond, a, b)?
            }
            (
                SymVal::Vec {
                    arr: a1,
                    len: l1,
                    ty_name: t1,
                    elem_ty: e1,
                },
                SymVal::Vec {
                    arr: a2,
                    len: l2,
                    elem_ty: e2,
                    ..
                },
            ) if e1 == e2 => {
                let arr = if e1 != TypeExpr::U64 || a1 == a2 {
                    a1
                } else {
                    self.symbols.short("(Array Int Int)", ite(&a1, &a2))
                };
                let len = if l1 == l2 {
                    l1
                } else {
                    self.symbols.short("Int", ite(&l1, &l2))
                };
                SymVal::Vec {
                    arr,
                    len,
                    ty_name: t1,
                    elem_ty: e1,
                }
            }
            (
                SymVal::Map {
                    vals: v1,
                    has: h1,
                    len: l1,
                    ty_name: t1,
                    val_ty: vt1,
                },
                SymVal::Map {
                    vals: v2,
                    has: h2,
                    len: l2,
                    val_ty: vt2,
                    ..
                },
            ) if vt1 == vt2 => {
                let vals = if v1 == v2 {
                    v1
                } else {
                    self.symbols.short("(Array Int Int)", ite(&v1, &v2))
                };
                let has = if h1 == h2 {
                    h1
                } else {
                    self.symbols.short("(Array Int Bool)", ite(&h1, &h2))
                };
                let len = if l1 == l2 {
                    l1
                } else {
                    self.symbols.short("Int", ite(&l1, &l2))
                };
                SymVal::Map {
                    vals,
                    has,
                    len,
                    ty_name: t1,
                    val_ty: vt1,
                }
            }
            _ => return None,
        })
    }

    pub(super) fn either_fields(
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

    /// The interpreter traps on signed addition, subtraction or multiplication
    /// outside the i64 range. Keep the exact mathematical result on success.
    pub(super) fn checked_i64(&mut self, term: String, label: String, state: &SymState) -> SymVal {
        self.obligations.push(Obligation {
            clause_label: format!("arithmetic safety: {label}"),
            fault_kind: format!("i64_overflow on {label}"),
            path_conds: state.path_conds.clone(),
            assertion: format!(
                "(let ((r! {term})) (and (>= r! {I64_MIN_STR}) (<= r! {I64_MAX_STR})))"
            ),
            extra_assumptions: state.assumptions.clone(),
            suggestions: vec!["bound the operands so the result fits in i64".into()],
            inspect_exprs: state.inspect_exprs.clone(),
        });
        SymVal::Int(term, TypeExpr::I64)
    }

    /// Normalize a signed result at most one word out of range, including
    /// i64::MIN / -1 and negation of i64::MIN. Measures use unbounded integers.
    pub(super) fn checked(&self, ty: TypeExpr, s: String) -> SymVal {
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
    pub(super) fn eval_measure(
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
    pub(super) fn conform(&self, v: SymVal, ty: &TypeExpr) -> SymVal {
        match ty {
            TypeExpr::I64 => v.into_i64(),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.conform(v, inner),
            TypeExpr::Named(name) => match self.refinements.get(name) {
                Some(alias) => self.conform(v, &alias.base_ty),
                // `let m: Map<u64, i64> = Map.new()` gives the elements their type while preserving
                // SMT Array theory state for tracked `Vec` and integer-keyed `Map`.
                None if container_method_ty(name, "len").is_some() => match v {
                    SymVal::Vec {
                        arr,
                        len,
                        ty_name,
                        elem_ty,
                    } if ty_name == *name => SymVal::Vec {
                        arr,
                        len,
                        ty_name,
                        elem_ty,
                    },
                    SymVal::Vec { arr, len, .. } if name == "Vec<u8>" => SymVal::Vec {
                        arr,
                        len,
                        ty_name: "Vec<u8>".into(),
                        elem_ty: TypeExpr::U64,
                    },
                    SymVal::Vec { len, .. } if name == "Vec<f32>" => SymVal::Vec {
                        arr: String::new(),
                        len,
                        ty_name: "Vec<f32>".into(),
                        elem_ty: TypeExpr::F64,
                    },
                    SymVal::Map { vals, has, len, .. } => {
                        if let Some(val_ty) = tracked_map_val_ty(name) {
                            SymVal::Map {
                                vals,
                                has,
                                len,
                                ty_name: name.clone(),
                                val_ty,
                            }
                        } else {
                            SymVal::Struct(name.clone(), BTreeMap::new())
                        }
                    }
                    _ => SymVal::Struct(name.clone(), BTreeMap::new()),
                },
                None => v,
            },
            _ => v,
        }
    }

    pub(super) fn conform_fields(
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

    pub(super) fn make_param_val(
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
                assumptions.push(u64_domain(prefix));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), ty.clone())
            }
            TypeExpr::I64 => {
                self.symbols.declare(prefix, "Int");
                assumptions.push(i64_domain(prefix));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), TypeExpr::I64)
            }
            TypeExpr::Bool => {
                self.symbols.declare(prefix, "Bool");
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Bool(prefix.to_string())
            }
            TypeExpr::F64 if self.symbols.floats => {
                // Inspect the input bits, since an SMT NaN has no unique payload.
                let bits = format!("{prefix}!bits");
                self.symbols.declare(&bits, "(_ BitVec 64)");
                inspect.push((human_prefix.to_string(), bits.clone()));
                fp::from_bits(&bits)
            }
            TypeExpr::F64 | TypeExpr::Str => SymVal::Opaque(ty.clone()),
            TypeExpr::Unit => SymVal::Unit,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.make_param_val(prefix, human_prefix, inner, assumptions, inspect)
            }
            TypeExpr::Named(sname) => {
                if let Some(def) = self.typestates.get(sname) {
                    return self.enum_input(def, prefix, human_prefix, assumptions, inspect);
                }
                if let Some(td) = self.refinements.get(sname) {
                    return self.make_param_val(
                        prefix,
                        human_prefix,
                        &td.base_ty,
                        assumptions,
                        inspect,
                    );
                }
                if matches!(
                    sname.as_str(),
                    "Vec" | "Vec<f64>" | "Vec<str>" | "Vec<u8>" | "Vec<f32>"
                ) {
                    let elem_ty = match sname.as_str() {
                        "Vec<f64>" | "Vec<f32>" => TypeExpr::F64,
                        "Vec<str>" => TypeExpr::Str,
                        _ => TypeExpr::U64,
                    };
                    let arr = if elem_ty == TypeExpr::U64 {
                        let a = format!("{prefix}!arr");
                        self.symbols.declare(&a, "(Array Int Int)");
                        a
                    } else {
                        String::new()
                    };
                    let len = format!("{prefix}!len");
                    self.symbols.declare(&len, "Int");
                    assumptions.push(format!("(and (>= {len} 0) (<= {len} {U64_MAX_STR}))"));
                    inspect.push((format!("{human_prefix}.len"), len.clone()));
                    return SymVal::Vec {
                        arr,
                        len,
                        ty_name: sname.clone(),
                        elem_ty,
                    };
                }
                if let Some(val_ty) = tracked_map_val_ty(sname) {
                    let vals = format!("{prefix}!vals");
                    let has = format!("{prefix}!has");
                    let len = format!("{prefix}!len");
                    self.symbols.declare(&vals, "(Array Int Int)");
                    self.symbols.declare(&has, "(Array Int Bool)");
                    self.symbols.declare(&len, "Int");
                    assumptions.push(format!("(and (>= {len} 0) (<= {len} {U64_MAX_STR}))"));
                    inspect.push((format!("{human_prefix}.len"), len.clone()));
                    return SymVal::Map {
                        vals,
                        has,
                        len,
                        ty_name: sname.clone(),
                        val_ty,
                    };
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
    pub(super) fn column_ty(&self, table: &str, field: &str) -> Option<TypeExpr> {
        Some(self.types.resolve(self.types.field(table, field)?).clone())
    }

    /// Reads a table cell. Every cell holds a value of the type of its column.
    pub(super) fn select_cell(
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

    pub(super) fn havoc_column(
        &mut self,
        table: &str,
        field: &str,
        prefix: &str,
        state: &mut SymState,
    ) {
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
    pub(super) fn havoc(&mut self, effects: &Effects, prefix: &str, state: &mut SymState) {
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
    pub(super) fn fork<T, O>(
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
    pub(super) fn eval_arms(
        &mut self,
        scrutinee: &SymVal,
        arms: &[MatchArm],
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        if let SymVal::Variants(_, cases) = scrutinee {
            return self.match_variants(cases, arms, state, initial, check_safety);
        }
        let (arm, rest) = arms.split_first()?;
        fn smt_int_lit(n: i128) -> String {
            if n < 0 {
                format!("(- {})", -n)
            } else {
                n.to_string()
            }
        }
        fn smt_simple_pat_cond(pat: &Pattern, val: &SymVal) -> Option<String> {
            match (pat, val) {
                (Pattern::Wildcard, _) => Some("true".into()),
                (Pattern::Int(n), SymVal::Int(s, _)) => {
                    Some(format!("(= {s} {})", smt_int_lit(*n)))
                }
                (
                    Pattern::Range {
                        start,
                        end,
                        inclusive,
                    },
                    SymVal::Int(s, _),
                ) => {
                    let lo = smt_int_lit(*start);
                    let hi = smt_int_lit(*end);
                    let upper = if *inclusive {
                        format!("(<= {s} {hi})")
                    } else {
                        format!("(< {s} {hi})")
                    };
                    Some(format!("(and (>= {s} {lo}) {upper})"))
                }
                (Pattern::Bool(want), SymVal::Bool(b)) => Some(if *want {
                    b.clone()
                } else {
                    format!("(not {b})")
                }),
                (Pattern::Or(alts), v) => {
                    let mut cs = Vec::with_capacity(alts.len());
                    for a in alts {
                        cs.push(smt_simple_pat_cond(a, v)?);
                    }
                    if cs.iter().any(|c| c == "true") {
                        Some("true".into())
                    } else if cs.len() == 1 {
                        Some(cs.remove(0))
                    } else {
                        Some(format!("(or {})", cs.join(" ")))
                    }
                }
                (Pattern::Tuple(sub), SymVal::Struct(_, sfields)) if sub.len() == sfields.len() => {
                    let mut cs = Vec::new();
                    for (i, sp) in sub.iter().enumerate() {
                        let fv = sfields.get(&format!("_{i}"))?;
                        let c = smt_simple_pat_cond(sp, fv)?;
                        if c != "true" {
                            cs.push(c);
                        }
                    }
                    match cs.len() {
                        0 => Some("true".into()),
                        1 => Some(cs.remove(0)),
                        _ => Some(format!("(and {})", cs.join(" "))),
                    }
                }
                _ => None,
            }
        }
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
            (Pattern::Int(n), SymVal::Int(s, _)) => {
                (Some(format!("(= {s} {})", smt_int_lit(*n))), None)
            }
            (Pattern::Range { .. }, SymVal::Int(_, _)) | (Pattern::Or(_), _) => {
                let c = smt_simple_pat_cond(&arm.pattern, scrutinee)?;
                if c == "true" {
                    (None, None)
                } else {
                    (Some(c), None)
                }
            }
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
            (Pattern::Tuple(pats), SymVal::Struct(_, fields)) if pats.len() == fields.len() => {
                let mut conds: Vec<String> = Vec::new();
                let mut binds: Vec<(&str, SymVal)> = Vec::new();
                let mut stack: Vec<(&Pattern, &SymVal)> = Vec::new();
                for (i, p) in pats.iter().enumerate() {
                    let fv = fields.get(&format!("_{i}"))?;
                    stack.push((p, fv));
                }
                while let Some((p, fv)) = stack.pop() {
                    match (p, fv) {
                        (Pattern::Wildcard, _) => {}
                        (Pattern::Bind(n), v) => binds.push((n.as_str(), v.clone())),
                        (Pattern::Int(n), SymVal::Int(s, _)) => {
                            conds.push(format!("(= {s} {})", smt_int_lit(*n)))
                        }
                        (Pattern::Range { .. }, SymVal::Int(_, _)) | (Pattern::Or(_), _) => {
                            let c = smt_simple_pat_cond(p, fv)?;
                            if c != "true" {
                                conds.push(c);
                            }
                        }
                        (Pattern::Bool(want), SymVal::Bool(b)) => {
                            conds.push(if *want {
                                b.clone()
                            } else {
                                format!("(not {b})")
                            });
                        }
                        (Pattern::Tuple(sub), SymVal::Struct(_, sfields))
                            if sub.len() == sfields.len() =>
                        {
                            for (i, sp) in sub.iter().enumerate() {
                                stack.push((sp, sfields.get(&format!("_{i}"))?));
                            }
                        }
                        _ => return None,
                    }
                }
                let pat_cond = match conds.len() {
                    0 => None,
                    1 => Some(conds.remove(0)),
                    _ => Some(format!("(and {})", conds.join(" "))),
                };
                let with_binds = |this: &mut Self, e: &Expr, state: &mut SymState| {
                    let depth = state.shadowed.len();
                    for (name, val) in &binds {
                        state.bind(name, val.clone());
                    }
                    let v = this.eval_expr(e, state, initial, check_safety);
                    state.leave_scope(depth);
                    v
                };
                let cond = match (pat_cond, &arm.guard) {
                    (None, None) => return with_binds(self, &arm.body, state),
                    (Some(pattern), None) => pattern,
                    (None, Some(guard)) => with_binds(self, guard, state)?.smt_expr()?,
                    (Some(pattern), Some(guard)) => {
                        let (guard, ()) = self.fork(
                            &pattern,
                            state,
                            |this, state| with_binds(this, guard, state),
                            |_, _| Some(()),
                        )?;
                        format!("(and {pattern} {})", guard.smt_expr()?)
                    }
                };
                if rest.is_empty() {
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
                    return with_binds(self, &arm.body, state);
                }
                let (matched, rest_val) = self.fork(
                    &cond,
                    state,
                    |this, state| with_binds(this, &arm.body, state),
                    |this, state| this.eval_arms(scrutinee, rest, state, initial, check_safety),
                )?;
                return self.either(&cond, matched, rest_val);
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
    pub(super) fn fresh_val_of(
        &mut self,
        prefix: &str,
        expr: &Expr,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let ty = self.types.expr_ty(expr, &state.var_tys())?;
        let assumptions = &mut state.assumptions;
        Some(self.untracked(|this| this.fresh_val_for_type(prefix, &ty, assumptions)))
    }

    pub(super) fn fresh_val_for_type(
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

    /// `condition`, which a call of `callee` brings with it: from its `requires`, its `ensures` or
    /// the type of a parameter or the result.
    fn eval_condition(
        &mut self,
        callee: &str,
        condition: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        // The calls in a condition have conditions, too.
        if self.conditions_of.iter().any(|f| f == callee) {
            self.unsupported_reason = Some(format!("a condition of `{callee}` calls `{callee}`"));
            return None;
        }
        self.conditions_of.push(callee.into());
        let term = self.eval_scalar(condition, state, initial, false);
        self.conditions_of.pop();
        term
    }

    fn assume_ret_refinement(
        &mut self,
        callee: &str,
        ret_ty: &TypeExpr,
        ret_val: &SymVal,
        post_state: &mut SymState,
        pre_snap: &SymState,
        needs: &[String],
    ) -> Option<()> {
        let TypeExpr::Named(aname) = ret_ty else {
            return Some(());
        };
        let Some(td) = self.refinements.get(aname).cloned() else {
            return Some(());
        };
        let mut rstate = post_state.clone();
        rstate.vars.insert("self".into(), ret_val.clone());
        let rsmt = self.eval_condition(callee, &td.predicate, &mut rstate, pre_snap)?;
        post_state.assumptions.push(if needs.is_empty() {
            rsmt
        } else {
            format!("(=> (and {}) {rsmt})", needs.join(" "))
        });
        Some(())
    }

    pub(super) fn eval_call_interprocedural(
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
                    let rsmt = self.eval_condition(callee, &td.predicate, &mut rstate, &rsnap)?;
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
            if check_safety
                && self.cur_fn_decreases.is_some()
                && callee != self.cur_fn_name
                && self.call_graph.fn_can_reach(callee, &self.cur_fn_name)
            {
                self.unsupported_reason = Some(format!(
                    "mutual recursion through `{}` cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                    callee
                ));
                return None;
            }
            let effects = self.effects.of_signature(&callee_fn);
            let mut pre_state = state.enter(entry_vars);

            // 1a. Verify every `requires` precondition of callee at this call site!
            let pre_snap = pre_state.clone();
            for (ridx, req) in callee_fn.requires.iter().enumerate() {
                let rsmt = self.eval_condition(callee, req, &mut pre_state, &pre_snap)?;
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
                let esmt = self.eval_condition(callee, ens, &mut post_state, &pre_snap)?;
                post_state.assumptions.push(if needs.is_empty() {
                    esmt
                } else {
                    format!("(=> (and {}) {esmt})", needs.join(" "))
                });
            }
            self.assume_ret_refinement(
                callee,
                &callee_fn.ret_ty,
                &ret_val,
                &mut post_state,
                &pre_snap,
                &needs,
            )?;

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
            let base_pc_len = state.path_conds.len();
            let saved_ret_ty = std::mem::replace(&mut self.cur_fn_ret_ty, callee_fn.ret_ty.clone());
            self.inline_depth += 1;
            let sub_state = state.enter(entry_vars.clone());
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
            self.cur_fn_ret_ty = saved_ret_ty;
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

            // Keep the scalar inlining budget. Enum joins coalesce paths by constructor.
            let limit = if matches!(&callee_fn.ret_ty, TypeExpr::Named(n) if self.typestates.contains_key(n))
            {
                MAX_PATHS
            } else {
                4
            };
            if (2..=limit).contains(&sub_paths.len())
                && callee_fn.params.iter().all(|p| p.mode != ParamMode::Mut)
                && sub_paths
                    .iter()
                    .all(|p| !p.failed && p.return_val.is_some() && p.tables == state.tables)
            {
                let mut merged: Option<SymVal> = None;
                let mut extra_assumps: Vec<String> = Vec::new();
                let mut ok = true;
                for p in sub_paths.into_iter().rev() {
                    let Some(rv) = p.return_val else {
                        ok = false;
                        break;
                    };
                    let val = self.conform(rv, &callee_fn.ret_ty);
                    let delta_conds = if p.path_conds.len() > base_pc_len {
                        &p.path_conds[base_pc_len..]
                    } else {
                        &[]
                    };
                    let guard = match delta_conds.len() {
                        0 => None,
                        1 => Some(delta_conds[0].clone()),
                        _ => Some(format!("(and {})", delta_conds.join(" "))),
                    };
                    for a in &p.assumptions {
                        if !state.assumptions.contains(a) {
                            let ga = match &guard {
                                Some(g) => format!("(=> {g} {a})"),
                                None => a.clone(),
                            };
                            if !extra_assumps.contains(&ga) {
                                extra_assumps.push(ga);
                            }
                        }
                    }
                    merged = match (merged.take(), guard) {
                        (None, _) => Some(val),
                        (Some(acc), Some(g)) => match self.either(&g, val, acc) {
                            Some(v) => Some(v),
                            None => {
                                ok = false;
                                break;
                            }
                        },
                        (Some(_), None) => {
                            ok = false;
                            break;
                        }
                    };
                }
                if ok {
                    if let Some(res) = merged {
                        for a in extra_assumps {
                            if !state.assumptions.contains(&a) {
                                state.assumptions.push(a);
                            }
                        }
                        return Some(res);
                    }
                }
            }
        }

        // Case 3: Multi-path (or deep) callee with a verified Refinement return type ->
        // modular refinement summary (callee's own return refinement is independently proven
        // by `verify_module`, while its parameter refinements were checked above).
        let has_ret_refinement = matches!(
            &callee_fn.ret_ty,
            TypeExpr::Named(aname) if self.refinements.contains_key(aname)
        );
        if has_ret_refinement && callee_fn.fails.is_empty() {
            if check_safety
                && self.cur_fn_decreases.is_some()
                && callee != self.cur_fn_name
                && self.call_graph.fn_can_reach(callee, &self.cur_fn_name)
            {
                self.unsupported_reason = Some(format!(
                    "mutual recursion through `{}` cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                    callee
                ));
                return None;
            }
            let effects = self.effects.of_signature(&callee_fn);
            let mut post_state = state.enter(entry_vars);
            let pre_snap = post_state.clone();
            self.havoc(&effects, &format!("post_{callee}"), &mut post_state);
            self.write_back(&callee_fn.params, args, &post_state, state)?;
            let ret_val = self.fresh_val_for_type(
                &format!("ret_{}", callee),
                &callee_fn.ret_ty,
                &mut post_state.assumptions,
            );
            self.assume_ret_refinement(
                callee,
                &callee_fn.ret_ty,
                &ret_val,
                &mut post_state,
                &pre_snap,
                &needs,
            )?;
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

        self.unsupported_reason = Some(format!(
            "multi-path uncontracted call `{}` requires contract or Tier 2 simulation",
            callee
        ));
        None
    }

    /// Copies the `mut` parameters of a finished call from `done` to the caller's variables.
    pub(super) fn write_back(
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
    pub(super) fn eval_scalar(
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

    pub(super) fn eval_expr(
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
    pub(super) fn own(&mut self, ty: &TypeExpr) -> Option<()> {
        if !mentions_any(ty, self.drop_writers) {
            return Some(());
        }
        self.unsupported_reason = Some(format!(
            "dropping a `{}` can change a table, which needs Tier 2 simulation",
            ty.display()
        ));
        None
    }

    pub(super) fn try_eval_expr(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<SymVal> {
        match expr {
            Expr::IntLit(v, _) => {
                // Out-of-word literals have different interpretations across
                // execution engines. This does not bound arithmetic in contracts.
                if !(i64::MIN as i128..=u64::MAX as i128).contains(v) {
                    self.unsupported_reason =
                        Some(format!("integer literal {v} is outside the i64/u64 range"));
                    return None;
                }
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
            Expr::FloatLit(bits, _) if self.symbols.floats => {
                Some(fp::from_bits(&format!("#x{bits:016x}")))
            }
            Expr::FloatLit(_, _) => Some(SymVal::Opaque(TypeExpr::F64)),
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
                if let SymVal::Float(term) = &v {
                    return (*op == UnaryOp::Neg)
                        .then(|| SymVal::Float(format!("(fp.neg {term})")));
                }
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
                if let (SymVal::Float(a), SymVal::Float(b)) = (&lv, &rv) {
                    return fp::binary(*op, a, b);
                }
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
                        if check_safety && num_ty == TypeExpr::I64 {
                            return Some(self.checked_i64(res, fmt::format_expr(expr), state));
                        }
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
                        if check_safety && num_ty == TypeExpr::I64 {
                            return Some(self.checked_i64(res, fmt::format_expr(expr), state));
                        }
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
                        if check_safety && num_ty == TypeExpr::I64 {
                            return Some(self.checked_i64(res, fmt::format_expr(expr), state));
                        }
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
                    // SMT integers in specifications can exceed the machine range.
                    // Elide a modulo operation only with an explicit range assumption.
                    BinOp::WrapAdd | BinOp::WrapSub
                        if rs == "0"
                            && num_ty == TypeExpr::U64
                            && state.assumptions.contains(&u64_domain(&ls)) =>
                    {
                        Some(SymVal::Int(ls, num_ty))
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
                    BinOp::Shl | BinOp::Shr => {
                        // Native and Wasm shifts consume the low six bits.
                        // Keep constant shifts in integer arithmetic. SMT div
                        // by a positive power of two rounds negative values
                        // down, which matches arithmetic right shift.
                        if let Expr::IntLit(k, _) = rhs.as_ref() {
                            let factor = 1u64 << (k & 63);
                            return Some(if *op == BinOp::Shl {
                                SymVal::wrapped(num_ty, &format!("(* {ls} {factor})"))
                            } else {
                                SymVal::Int(format!("(div {ls} {factor})"), num_ty)
                            });
                        }
                        let shift = if *op == BinOp::Shl {
                            "bvshl"
                        } else if num_ty == TypeExpr::I64 {
                            "bvashr"
                        } else {
                            "bvlshr"
                        };
                        let bits =
                            format!("({shift} ((_ int2bv 64) {ls}) ((_ int2bv 64) (mod {rs} 64)))");
                        Some(SymVal::wrapped(num_ty, &format!("(bv2int {bits})")))
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                        if *op == BinOp::BitAnd {
                            if let Expr::IntLit(mask, _) = rhs.as_ref() {
                                if *mask > 0
                                    && *mask <= u64::MAX as i128
                                    && (num_ty == TypeExpr::U64 || *mask <= i64::MAX as i128)
                                    && (*mask & (*mask + 1)) == 0
                                {
                                    return Some(SymVal::Int(
                                        format!("(mod {ls} {})", *mask + 1),
                                        num_ty,
                                    ));
                                }
                            }
                        }
                        let op = match op {
                            BinOp::BitAnd => "bvand",
                            BinOp::BitOr => "bvor",
                            _ => "bvxor",
                        };
                        let bits =
                            format!("(bv2int ({op} ((_ int2bv 64) {ls}) ((_ int2bv 64) {rs})))");
                        Some(if num_ty == TypeExpr::I64 {
                            SymVal::wrapped(num_ty, &bits)
                        } else {
                            SymVal::Int(bits, num_ty)
                        })
                    }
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
                if !state.vars.contains_key(receiver) && args.len() == 1 {
                    let cap_vec = match (receiver.as_str(), method.as_str()) {
                        ("Vec", "with_capacity") | ("Vec<u64>", "with_capacity") => {
                            Some(("((as const (Array Int Int)) 0)", "Vec", TypeExpr::U64))
                        }
                        ("Vec", "with_capacity_f64") | ("Vec<f64>", "with_capacity") => {
                            Some(("", "Vec<f64>", TypeExpr::F64))
                        }
                        ("Vec", "with_capacity_str") | ("Vec<str>", "with_capacity") => {
                            Some(("", "Vec<str>", TypeExpr::Str))
                        }
                        ("Vec", "with_capacity_u8") | ("Vec<u8>", "with_capacity") => {
                            Some(("((as const (Array Int Int)) 0)", "Vec<u8>", TypeExpr::U64))
                        }
                        ("Vec", "with_capacity_f32") | ("Vec<f32>", "with_capacity") => {
                            Some(("", "Vec<f32>", TypeExpr::F64))
                        }
                        _ => None,
                    };
                    if let Some((arr, ty_name, elem_ty)) = cap_vec {
                        let _ = self.eval_expr(&args[0].expr, state, initial, check_safety)?;
                        return Some(SymVal::Vec {
                            arr: arr.into(),
                            len: "0".into(),
                            ty_name: ty_name.into(),
                            elem_ty,
                        });
                    }
                }
                if !state.vars.contains_key(receiver) && args.is_empty() {
                    if receiver == "Vec" && method == "new" {
                        return Some(SymVal::Vec {
                            arr: "((as const (Array Int Int)) 0)".into(),
                            len: "0".into(),
                            ty_name: "Vec".into(),
                            elem_ty: TypeExpr::U64,
                        });
                    }
                    if (receiver == "Vec" && method == "new_f64")
                        || (receiver == "Vec<f64>" && method == "new")
                    {
                        return Some(SymVal::Vec {
                            arr: String::new(),
                            len: "0".into(),
                            ty_name: "Vec<f64>".into(),
                            elem_ty: TypeExpr::F64,
                        });
                    }
                    if (receiver == "Vec" && method == "new_str")
                        || (receiver == "Vec<str>" && method == "new")
                    {
                        return Some(SymVal::Vec {
                            arr: String::new(),
                            len: "0".into(),
                            ty_name: "Vec<str>".into(),
                            elem_ty: TypeExpr::Str,
                        });
                    }
                    if (receiver == "Vec" && method == "new_u8")
                        || (receiver == "Vec<u8>" && method == "new")
                    {
                        return Some(SymVal::Vec {
                            arr: "((as const (Array Int Int)) 0)".into(),
                            len: "0".into(),
                            ty_name: "Vec<u8>".into(),
                            elem_ty: TypeExpr::U64,
                        });
                    }
                    if (receiver == "Vec" && method == "new_f32")
                        || (receiver == "Vec<f32>" && method == "new")
                    {
                        return Some(SymVal::Vec {
                            arr: String::new(),
                            len: "0".into(),
                            ty_name: "Vec<f32>".into(),
                            elem_ty: TypeExpr::F64,
                        });
                    }
                    if matches!(method.as_str(), "new" | "with_capacity") {
                        if let Some(val_ty) = tracked_map_val_ty(receiver) {
                            for a in args {
                                let _ = self.eval_expr(&a.expr, state, initial, check_safety);
                            }
                            return Some(SymVal::Map {
                                vals: "((as const (Array Int Int)) 0)".into(),
                                has: "((as const (Array Int Bool)) false)".into(),
                                len: "0".into(),
                                ty_name: receiver.clone(),
                                val_ty,
                            });
                        }
                    }
                }
                // Arguments may mutate this very receiver (e.g. v.push(v.pop())).
                // Read its current contents only after evaluating them, exactly once.
                let values = self.eval_method_args(args, state, initial, check_safety)?;
                if let Some(recv_val @ (SymVal::Vec { .. } | SymVal::Map { .. })) =
                    state.vars.get(receiver).cloned()
                {
                    if let Some((ret_val, updated)) = self.eval_tracked_container_method(
                        recv_val,
                        receiver,
                        method,
                        args,
                        state,
                        values,
                        check_safety,
                    ) {
                        if let Some(next_recv) = updated {
                            state.vars.insert(receiver.clone(), next_recv);
                        }
                        return Some(ret_val);
                    }
                }
                let receiver_ty = state.vars.get(receiver).map(SymVal::ty);
                let effects =
                    self.effects
                        .of_method_call(receiver, receiver_ty.as_ref(), method, args);
                if check_safety
                    && self.cur_fn_decreases.is_some()
                    && (effects.runs_handler
                        || self.call_graph.method_can_reach(method, &self.cur_fn_name))
                {
                    self.unsupported_reason = Some(format!(
                        "indirect call `{}.{}` may re-enter `{}` and cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                        receiver, method, self.cur_fn_name
                    ));
                    return None;
                }
                self.untracked(|this| this.havoc(&effects, method, state));
                self.fresh_val_of(method, expr, state)
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                // A specification view projects the current symbolic array.
                // Unlike ordinary contract evaluation, vector reads must prove
                // their bound (including on short-circuited paths).
                if let Some(name) = view_receiver(receiver, method, args) {
                    if let Some(
                        SymVal::Vec {
                            elem_ty: TypeExpr::U64,
                            ..
                        }
                        | SymVal::Map { .. },
                    ) = state.vars.get(name)
                    {
                        let values = self.eval_method_args(args, state, initial, true)?;
                        let (value, _) = self.eval_tracked_container_method(
                            state.vars.get(name)?.clone(),
                            name,
                            method,
                            args,
                            state,
                            values,
                            true,
                        )?;
                        return Some(value);
                    }
                }
                let recv_val = self.eval_expr(receiver, state, initial, check_safety)?;
                let values = self.eval_method_args(args, state, initial, check_safety)?;
                if matches!(recv_val, SymVal::Vec { .. } | SymVal::Map { .. }) {
                    let label = fmt::format_expr(receiver);
                    if let Some((ret_val, updated)) = self.eval_tracked_container_method(
                        current_place(state, receiver).unwrap_or(&recv_val).clone(),
                        &label,
                        method,
                        args,
                        state,
                        values,
                        check_safety,
                    ) {
                        if let Some(next_recv) = updated {
                            update_place_val(state, receiver, next_recv);
                        }
                        return Some(ret_val);
                    }
                }
                let receiver_ty = recv_val.ty();
                let mut root_expr = receiver.as_ref();
                while let Expr::FieldAccess { expr: inner, .. } = root_expr {
                    root_expr = inner;
                }
                let root = match root_expr {
                    Expr::Var(name, _) => name.as_str(),
                    _ => "",
                };
                let effects = self
                    .effects
                    .of_method_call(root, Some(&receiver_ty), method, args);
                if check_safety
                    && self.cur_fn_decreases.is_some()
                    && (effects.runs_handler
                        || self.call_graph.method_can_reach(method, &self.cur_fn_name))
                {
                    self.unsupported_reason = Some(format!(
                        "indirect call `{}.{}` may re-enter `{}` and cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                        fmt::format_expr(receiver),
                        method,
                        self.cur_fn_name
                    ));
                    return None;
                }
                self.untracked(|this| this.havoc(&effects, method, state));
                self.fresh_val_of(method, expr, state)
            }
            Expr::VecLit { elems, .. } => {
                let lit_ty = self.types.expr_ty(expr, &state.var_tys());
                if let Some(TypeExpr::Named(n)) = lit_ty {
                    if n != "Vec" {
                        for e in elems {
                            let _ = self.eval_expr(e, state, initial, check_safety);
                        }
                        if matches!(n.as_str(), "Vec<f64>" | "Vec<str>") {
                            let elem_ty = if n == "Vec<f64>" {
                                TypeExpr::F64
                            } else {
                                TypeExpr::Str
                            };
                            return Some(SymVal::Vec {
                                arr: String::new(),
                                len: elems.len().to_string(),
                                ty_name: n,
                                elem_ty,
                            });
                        }
                        return Some(SymVal::Struct(n, BTreeMap::new()));
                    }
                }
                let mut arr = "((as const (Array Int Int)) 0)".to_string();
                for (i, e) in elems.iter().enumerate() {
                    let ev = self.eval_expr(e, state, initial, check_safety)?;
                    let Some(esmt) = self.conform(ev, &TypeExpr::U64).smt_expr() else {
                        return Some(SymVal::Struct("Vec".into(), BTreeMap::new()));
                    };
                    arr = self
                        .symbols
                        .short("(Array Int Int)", format!("(store {arr} {i} {esmt})"));
                }
                Some(SymVal::Vec {
                    arr,
                    len: elems.len().to_string(),
                    ty_name: "Vec".into(),
                    elem_ty: TypeExpr::U64,
                })
            }
            Expr::TableIndex { table, key, .. } if !self.tables.contains_key(table) => {
                let kv = self.eval_expr(key, state, initial, check_safety)?;
                match state.vars.get(table).cloned() {
                    Some(SymVal::Vec {
                        arr,
                        len,
                        ty_name,
                        elem_ty,
                    }) => {
                        let ksmt = kv.smt_expr()?;
                        Some(self.eval_vec_index(
                            table,
                            &arr,
                            &len,
                            &ty_name,
                            &elem_ty,
                            key,
                            &ksmt,
                            state,
                            check_safety,
                        ))
                    }
                    Some(SymVal::Map {
                        vals, has, val_ty, ..
                    }) => {
                        let ksmt = kv.smt_expr()?;
                        Some(self.eval_map_get(&vals, &has, &ksmt, &val_ty, state))
                    }
                    _ => self.fresh_val_of("element", expr, state),
                }
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, state, initial, check_safety)
            }
            Expr::Try { expr: inner, .. } => {
                let v = self.eval_expr(inner, state, initial, check_safety)?;
                // Only a statement boundary can propagate a conditional early return.
                if matches!(v, SymVal::Variants(..)) {
                    return None;
                }
                if let SymVal::Variant(ref ts, ref variant, ref fields) = v {
                    if let Some(kind) = self.types.classify_try_ty(&TypeExpr::Named(ts.clone())) {
                        return match (kind, variant.as_str()) {
                            (
                                crate::verify::expr_ty::TryKind::Option { some_field, .. },
                                "Some",
                            ) => fields.get(&some_field).cloned(),
                            (crate::verify::expr_ty::TryKind::Result { ok_field, .. }, "Ok") => {
                                fields.get(&ok_field).cloned()
                            }
                            _ => None,
                        };
                    }
                }
                Some(v)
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

    /// Evaluates the operand of `?` into one or more symbolic `(state, value)` paths, allowing
    /// pure contract-less `Option`/`Result` helpers (such as `safe_div`) to split cleanly into
    /// `Some`/`Ok` continuation paths and `None`/`Err` early-return paths.
    pub(super) fn eval_try_source_paths(
        &mut self,
        inner: &Expr,
        cur: &mut SymState,
        initial: &SymState,
    ) -> Option<Vec<(SymState, SymVal)>> {
        let paths = self.try_sources(inner, cur, initial)?;
        let mut out = Vec::new();
        for (state, val) in paths {
            if let SymVal::Variants(_, cases) = val {
                for (guard, case) in cases {
                    let mut branch = state.clone();
                    branch.path_conds.push(guard);
                    out.push((branch, case));
                }
            } else {
                out.push((state, val));
            }
        }
        Some(out)
    }

    fn try_sources(
        &mut self,
        inner: &Expr,
        cur: &mut SymState,
        initial: &SymState,
    ) -> Option<Vec<(SymState, SymVal)>> {
        if let Expr::Call { callee, args, .. } = inner {
            if self.inline_depth < 4 && callee != &self.cur_fn_name {
                if let Some(callee_fn) = self.fns.get(callee).cloned() {
                    if callee_fn.requires.is_empty()
                        && callee_fn.ensures.is_empty()
                        && callee_fn.fails.is_empty()
                        && self.types.classify_try_ty(&callee_fn.ret_ty).is_some()
                    {
                        let mut eval_args = Vec::with_capacity(args.len());
                        for (p, a) in callee_fn.params.iter().zip(args) {
                            let v = self.eval_expr(&a.expr, cur, initial, true)?;
                            eval_args.push(self.conform(v, &p.ty));
                        }
                        for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                            if let TypeExpr::Named(aname) = &p.ty {
                                if let Some(td) = self.refinements.get(aname) {
                                    let mut rstate = cur.clone();
                                    rstate.vars.insert("self".into(), v.clone());
                                    let rsnap = rstate.clone();
                                    let rsmt = self.eval_scalar(
                                        &td.predicate,
                                        &mut rstate,
                                        &rsnap,
                                        false,
                                    )?;
                                    self.obligations.push(Obligation {
                                        clause_label: format!(
                                            "refinement `{}` on `{}({})`: {}",
                                            aname,
                                            callee,
                                            p.name,
                                            fmt::format_expr(&td.predicate)
                                        ),
                                        fault_kind: format!("refinement_violated({})", aname),
                                        path_conds: cur.path_conds.clone(),
                                        assertion: rsmt,
                                        extra_assumptions: cur.assumptions.clone(),
                                        suggestions: vec![],
                                        inspect_exprs: cur.inspect_exprs.clone(),
                                    });
                                }
                            }
                        }
                        let params = callee_fn.params.iter().map(|p| p.name.clone());
                        let entry_vars: BTreeMap<_, _> = params.zip(eval_args).collect();
                        let saved_ret_ty =
                            std::mem::replace(&mut self.cur_fn_ret_ty, callee_fn.ret_ty.clone());
                        self.inline_depth += 1;
                        let sub_state = cur.enter(entry_vars);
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
                        self.cur_fn_ret_ty = saved_ret_ty;
                        complete?;
                        if (1..=MAX_PATHS).contains(&sub_paths.len())
                            && sub_paths
                                .iter()
                                .all(|p| !p.failed && p.return_val.is_some())
                        {
                            let mut out = Vec::with_capacity(sub_paths.len());
                            for mut p in sub_paths {
                                p.leave_scope(0);
                                let mut next = cur.clone();
                                next.path_conds = p.path_conds.clone();
                                next.tables = p.tables.clone();
                                next.assumptions = p.assumptions.clone();
                                next.inspect_exprs = p.inspect_exprs.clone();
                                self.write_back(&callee_fn.params, args, &p, &mut next)?;
                                let rv = self.conform(p.return_val?, &callee_fn.ret_ty);
                                out.push((next, rv));
                            }
                            return Some(out);
                        }
                        // The arguments have already been evaluated. Never execute them twice.
                        self.unsupported_reason =
                            Some(format!("unsupported return paths in `{callee}?`"));
                        return None;
                    }
                }
            }
        }
        let v = self.eval_expr(inner, cur, initial, true)?;
        Some(vec![(cur.clone(), v)])
    }

    /// Splits a `SymVal` through `?`:
    /// - `Some(Ok(unwrapped))`: continue with `unwrapped`
    /// - `Some(Err(early_ret))`: short-circuit return `early_ret` from the enclosing function
    /// - `None`: value is not an `Option`/`Result` (legacy `fails` passthrough)
    pub(super) fn split_try_val(&self, val: &SymVal) -> Option<Result<SymVal, SymVal>> {
        let SymVal::Variant(ts, variant, fields) = val else {
            return None;
        };
        let inner_kind = self.types.classify_try_ty(&TypeExpr::Named(ts.clone()))?;
        let ret_kind = self.types.classify_try_ty(&self.cur_fn_ret_ty)?;
        match (inner_kind, ret_kind, variant.as_str()) {
            (
                crate::verify::expr_ty::TryKind::Option { some_field, .. },
                crate::verify::expr_ty::TryKind::Option { .. },
                "Some",
            ) => fields.get(&some_field).cloned().map(Ok),
            (
                crate::verify::expr_ty::TryKind::Option { .. },
                crate::verify::expr_ty::TryKind::Option {
                    enum_name: ret_enum,
                    ..
                },
                "None",
            ) => Some(Err(SymVal::Variant(
                ret_enum,
                "None".into(),
                BTreeMap::new(),
            ))),
            (
                crate::verify::expr_ty::TryKind::Result { ok_field, .. },
                crate::verify::expr_ty::TryKind::Result { .. },
                "Ok",
            ) => fields.get(&ok_field).cloned().map(Ok),
            (
                crate::verify::expr_ty::TryKind::Result { err_field, .. },
                crate::verify::expr_ty::TryKind::Result {
                    enum_name: ret_enum,
                    err_field: ret_err_field,
                    ..
                },
                "Err",
            ) => {
                let ev = fields.get(&err_field)?.clone();
                let mut rfs = BTreeMap::new();
                rfs.insert(ret_err_field, ev);
                Some(Err(SymVal::Variant(ret_enum, "Err".into(), rfs)))
            }
            _ => None,
        }
    }

    pub(super) fn assume_int_domain(&self, term: &str, ty: &TypeExpr, state: &mut SymState) {
        let (lo, hi) = match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => ("0", U64_MAX_STR),
            TypeExpr::I64 => (I64_MIN_STR, I64_MAX_STR),
            _ => return,
        };
        let domain = format!("(and (>= {term} {lo}) (<= {term} {hi}))");
        if !state.assumptions.contains(&domain) {
            state.assumptions.push(domain);
        }
    }

    fn assume_has_implies_nonempty(&self, present: &str, len: &str, state: &mut SymState) {
        let imp = format!("(=> {present} (>= {len} 1))");
        if !state.assumptions.contains(&imp) {
            state.assumptions.push(imp);
        }
    }

    pub(super) fn emit_vec_bounds_obligation(
        &mut self,
        label: &str,
        len: &str,
        idx_expr: &Expr,
        idx_smt: &str,
        state: &SymState,
    ) {
        self.obligations.push(Obligation {
            clause_label: format!("vec bounds safety: {label}[{}]", fmt::format_expr(idx_expr)),
            fault_kind: "vec_index_out_of_bounds".into(),
            path_conds: state.path_conds.clone(),
            assertion: format!("(and (>= {idx_smt} 0) (< {idx_smt} {len}))"),
            extra_assumptions: state.assumptions.clone(),
            suggestions: vec![format!(
                "ensure 0 <= {} < {label}.len() before indexing",
                fmt::format_expr(idx_expr)
            )],
            inspect_exprs: state.inspect_exprs.clone(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_vec_index(
        &mut self,
        label: &str,
        arr: &str,
        len: &str,
        ty_name: &str,
        elem_ty: &TypeExpr,
        idx_expr: &Expr,
        idx_smt: &str,
        state: &mut SymState,
        check_safety: bool,
    ) -> SymVal {
        if check_safety {
            self.emit_vec_bounds_obligation(label, len, idx_expr, idx_smt, state);
        }
        if *elem_ty != TypeExpr::U64 {
            return SymVal::Opaque(elem_ty.clone());
        }
        let elem = format!("(select {arr} {idx_smt})");
        if ty_name == "Vec<u8>" {
            let domain = format!("(and (>= {elem} 0) (<= {elem} 255))");
            if !state.assumptions.contains(&domain) {
                state.assumptions.push(domain);
            }
        } else {
            self.assume_int_domain(&elem, &TypeExpr::U64, state);
        }
        SymVal::Int(elem, TypeExpr::U64)
    }

    pub(super) fn eval_map_get(
        &mut self,
        vals: &str,
        has: &str,
        k_smt: &str,
        val_ty: &TypeExpr,
        state: &mut SymState,
    ) -> SymVal {
        let raw = format!("(select {vals} {k_smt})");
        self.assume_int_domain(&raw, val_ty, state);
        let val = format!("(ite (select {has} {k_smt}) {raw} 0)");
        SymVal::Int(val, val_ty.clone())
    }

    fn eval_method_args(
        &mut self,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
        check_safety: bool,
    ) -> Option<Vec<SymVal>> {
        args.iter()
            .map(|arg| self.eval_expr(&arg.expr, state, initial, check_safety))
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_tracked_container_method(
        &mut self,
        recv: SymVal,
        label: &str,
        method: &str,
        args: &[CallArg],
        state: &mut SymState,
        values: Vec<SymVal>,
        check_safety: bool,
    ) -> Option<(SymVal, Option<SymVal>)> {
        let mut values = values.into_iter();
        match recv {
            SymVal::Vec {
                arr,
                len,
                ty_name,
                elem_ty,
            } => match method {
                "len" if args.is_empty() => Some((SymVal::Int(len, TypeExpr::U64), None)),
                "reserve" if args.len() == 1 => Some((SymVal::Unit, None)),
                "clear" if args.is_empty() => Some((
                    SymVal::Unit,
                    Some(SymVal::Vec {
                        arr,
                        len: "0".into(),
                        ty_name,
                        elem_ty,
                    }),
                )),
                "bytes" if args.is_empty() => {
                    let b = match ty_name.as_str() {
                        "Vec<u8>" => len,
                        "Vec<f32>" => format!("(* {len} 4)"),
                        _ => format!("(* {len} 8)"),
                    };
                    Some((SymVal::Int(b, TypeExpr::U64), None))
                }
                "push" if args.len() == 1 => {
                    let v = values.next()?;
                    let new_len = self.symbols.short("Int", format!("(+ {len} 1)"));
                    let new_arr = if elem_ty == TypeExpr::U64 {
                        let v_smt = self.conform(v, &TypeExpr::U64).smt_expr()?;
                        let stored = if ty_name == "Vec<u8>" {
                            format!("(mod {v_smt} 256)")
                        } else {
                            v_smt
                        };
                        self.symbols
                            .short("(Array Int Int)", format!("(store {arr} {len} {stored})"))
                    } else {
                        arr
                    };
                    Some((
                        SymVal::Unit,
                        Some(SymVal::Vec {
                            arr: new_arr,
                            len: new_len,
                            ty_name,
                            elem_ty,
                        }),
                    ))
                }
                "get" | "get_unchecked" if args.len() == 1 => {
                    let iv = values.next()?;
                    let ismt = iv.smt_expr()?;
                    let res = self.eval_vec_index(
                        label,
                        &arr,
                        &len,
                        &ty_name,
                        &elem_ty,
                        &args[0].expr,
                        &ismt,
                        state,
                        check_safety,
                    );
                    Some((res, None))
                }
                "set" | "set_unchecked" if args.len() == 2 => {
                    let iv = values.next()?;
                    let ismt = iv.smt_expr()?;
                    let vv = values.next()?;
                    if check_safety {
                        self.emit_vec_bounds_obligation(label, &len, &args[0].expr, &ismt, state);
                    }
                    let new_arr = if elem_ty == TypeExpr::U64 {
                        let vsmt = self.conform(vv, &TypeExpr::U64).smt_expr()?;
                        let stored = if ty_name == "Vec<u8>" {
                            format!("(mod {vsmt} 256)")
                        } else {
                            vsmt
                        };
                        self.symbols
                            .short("(Array Int Int)", format!("(store {arr} {ismt} {stored})"))
                    } else {
                        arr
                    };
                    Some((
                        SymVal::Unit,
                        Some(SymVal::Vec {
                            arr: new_arr,
                            len,
                            ty_name,
                            elem_ty,
                        }),
                    ))
                }
                "pop" if args.is_empty() => {
                    let new_len = self
                        .symbols
                        .short("Int", format!("(ite (= {len} 0) 0 (- {len} 1))"));
                    let ret = if elem_ty == TypeExpr::U64 {
                        let last = format!("(select {arr} (- {len} 1))");
                        self.assume_int_domain(&last, &TypeExpr::U64, state);
                        let r = self
                            .symbols
                            .short("Int", format!("(ite (= {len} 0) 0 {last})"));
                        SymVal::Int(r, TypeExpr::U64)
                    } else {
                        SymVal::Opaque(elem_ty.clone())
                    };
                    Some((
                        ret,
                        Some(SymVal::Vec {
                            arr,
                            len: new_len,
                            ty_name,
                            elem_ty,
                        }),
                    ))
                }
                "sum" if args.is_empty() => {
                    if elem_ty != TypeExpr::U64 {
                        return Some((SymVal::Opaque(elem_ty), None));
                    }
                    if let Some(bound) = stmt::known_vec_len(&len, state, &self.symbols) {
                        let n = bound.max;
                        if n == 0 {
                            return Some((SymVal::Int("0".into(), TypeExpr::U64), None));
                        }
                        if n <= 16 {
                            let mut parts = Vec::with_capacity(n);
                            for i in 0..n {
                                // Guard the value before constraining its domain: an
                                // absent slot contributes zero and its storage is unconstrained.
                                let el = if bound.exact {
                                    format!("(select {arr} {i})")
                                } else {
                                    format!("(ite (< {i} {len}) (select {arr} {i}) 0)")
                                };
                                if ty_name == "Vec<u8>" {
                                    state
                                        .assumptions
                                        .push(format!("(and (>= {el} 0) (<= {el} 255))"));
                                } else {
                                    self.assume_int_domain(&el, &TypeExpr::U64, state);
                                }
                                parts.push(el);
                            }
                            let sum = if n == 1 {
                                SymVal::Int(parts.remove(0), TypeExpr::U64)
                            } else {
                                SymVal::wrapped(TypeExpr::U64, &format!("(+ {})", parts.join(" ")))
                            };
                            return Some((sum, None));
                        }
                    }
                    let fresh = self.untracked(|this| {
                        this.fresh_val_for_type("sum", &TypeExpr::U64, &mut state.assumptions)
                    });
                    Some((fresh, None))
                }
                _ => None,
            },
            SymVal::Map {
                vals,
                has,
                len,
                ty_name,
                val_ty,
            } => match method {
                "len" if args.is_empty() => Some((SymVal::Int(len, TypeExpr::U64), None)),
                "reserve" if args.len() == 1 => Some((SymVal::Unit, None)),
                "has" if args.len() == 1 => {
                    let kv = values.next()?;
                    let ksmt = kv.smt_expr()?;
                    let present = format!("(select {has} {ksmt})");
                    self.assume_has_implies_nonempty(&present, &len, state);
                    Some((SymVal::Bool(present), None))
                }
                "get" if args.len() == 1 => {
                    let kv = values.next()?;
                    let ksmt = kv.smt_expr()?;
                    let res = self.eval_map_get(&vals, &has, &ksmt, &val_ty, state);
                    Some((res, None))
                }
                "set" if args.len() == 2 => {
                    let kv = values.next()?;
                    let ksmt = kv.smt_expr()?;
                    let vv = values.next()?;
                    let vsmt = self.conform(vv, &val_ty).smt_expr()?;
                    let was_present = format!("(select {has} {ksmt})");
                    self.assume_has_implies_nonempty(&was_present, &len, state);
                    let new_vals = self
                        .symbols
                        .short("(Array Int Int)", format!("(store {vals} {ksmt} {vsmt})"));
                    let new_has = self
                        .symbols
                        .short("(Array Int Bool)", format!("(store {has} {ksmt} true)"));
                    let new_len = self
                        .symbols
                        .short("Int", format!("(ite {was_present} {len} (+ {len} 1))"));
                    Some((
                        SymVal::Unit,
                        Some(SymVal::Map {
                            vals: new_vals,
                            has: new_has,
                            len: new_len,
                            ty_name,
                            val_ty,
                        }),
                    ))
                }
                "remove" if args.len() == 1 => {
                    let kv = values.next()?;
                    let ksmt = kv.smt_expr()?;
                    let was_present = format!("(select {has} {ksmt})");
                    self.assume_has_implies_nonempty(&was_present, &len, state);
                    let new_vals = self
                        .symbols
                        .short("(Array Int Int)", format!("(store {vals} {ksmt} 0)"));
                    let new_has = self
                        .symbols
                        .short("(Array Int Bool)", format!("(store {has} {ksmt} false)"));
                    let new_len = self
                        .symbols
                        .short("Int", format!("(ite {was_present} (- {len} 1) {len})"));
                    Some((
                        SymVal::Bool(was_present),
                        Some(SymVal::Map {
                            vals: new_vals,
                            has: new_has,
                            len: new_len,
                            ty_name,
                            val_ty,
                        }),
                    ))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

// Re-read only a variable or a chain of fields, never a computed receiver.
fn current_place<'a>(state: &'a SymState, place: &Expr) -> Option<&'a SymVal> {
    match place {
        Expr::Var(name, _) => state.vars.get(name),
        Expr::FieldAccess { expr, field, .. } => match current_place(state, expr)? {
            SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => fields.get(field),
            _ => None,
        },
        _ => None,
    }
}

fn update_place_val(state: &mut SymState, place: &Expr, new_val: SymVal) -> bool {
    fn set_in_fields(val: &mut SymVal, path: &[&str], new_val: SymVal) -> bool {
        let Some((first, rest)) = path.split_first() else {
            *val = new_val;
            return true;
        };
        let fields = match val {
            SymVal::Struct(_, fs) | SymVal::Variant(_, _, fs) => fs,
            _ => return false,
        };
        if rest.is_empty() {
            fields.insert((*first).to_string(), new_val);
            true
        } else if let Some(inner) = fields.get_mut(*first) {
            set_in_fields(inner, rest, new_val)
        } else {
            false
        }
    }
    let mut fields_rev = Vec::new();
    let mut cur = place;
    while let Expr::FieldAccess { expr, field, .. } = cur {
        fields_rev.push(field.as_str());
        cur = expr;
    }
    let Expr::Var(root, _) = cur else {
        return false;
    };
    fields_rev.reverse();
    if fields_rev.is_empty() {
        state.vars.insert(root.clone(), new_val);
        true
    } else if let Some(root_val) = state.vars.get_mut(root) {
        set_in_fields(root_val, &fields_rev, new_val)
    } else {
        false
    }
}
