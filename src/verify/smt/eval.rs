//! Symbolic expression, contract, and interprocedural call evaluation for SMT proofs.

use super::drops::mentions_any;
use super::*;
use crate::opt::drop_pass::is_element_drop;
use crate::verify::builtins;
use crate::verify::expr_ty::{TryKind, vec_elem_ty, view_receiver};

// Fold only closed expressions whose every intermediate is identical in the
// signed and unsigned word domains. Never evaluate calls in the verifier.
fn comptime_word(expr: &Expr) -> Option<i64> {
    let n = match expr {
        Expr::IntLit(n, _) => i64::try_from(*n).ok()?,
        Expr::Comptime { expr, .. } => return comptime_word(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = comptime_word(lhs)?;
            let b = comptime_word(rhs)?;
            match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => a.checked_div(b),
                BinOp::Mod => a.checked_rem(b),
                _ => None,
            }?
        }
        _ => return None,
    };
    (n >= 0).then_some(n)
}

pub(super) fn u64_domain(term: &str) -> String {
    format!("(and (>= {term} 0) (<= {term} {U64_MAX_STR}))")
}

pub(super) fn i64_domain(term: &str) -> String {
    format!("(and (>= {term} {I64_MIN_STR}) (<= {term} {I64_MAX_STR}))")
}

pub(super) struct SmtBuilder<'a> {
    pub(super) sources: &'a BTreeMap<String, Block>,
    pub(super) source: Option<&'a Block>,
    pub(super) model_labels: BTreeMap<String, (String, Span)>,
    pub(super) structs: &'a BTreeMap<String, StructDef>,
    pub(super) tables: &'a BTreeMap<String, TableDef>,
    pub(super) typestates: &'a BTreeMap<String, TypestateDef>,
    pub(super) fns: &'a BTreeMap<String, FnDef>,
    pub(super) methods: &'a BTreeMap<(String, String), Vec<Vec<Param>>>,
    pub(super) refinements: &'a BTreeMap<String, RefinementTypeDef>,
    pub(super) types: &'a DeclaredTypes,
    pub(super) effects: EffectScan<'a>,
    pub(super) call_graph: &'a CallGraph,
    /// The functions with the bodies of a method, by the trait and its name.
    pub(super) impls: &'a BTreeMap<(String, String), Vec<String>>,
    /// The traits of the type parameters of the function under proof.
    pub(super) bounds: &'a [(String, String)],
    /// The types whose values run a `drop` that a proof has to follow.
    pub(super) dropped: &'a BTreeSet<String>,
    /// The types whose drops are missing in the body of the function under proof.
    pub(super) unwritten_drops: BTreeSet<String>,
    pub(super) symbols: Symbols,
    /// The columns when the function starts.
    pub(super) initial_columns: Columns,
    pub(super) inline_depth: usize,
    pub(super) expanding_enums: BTreeSet<String>,
    /// The functions of which a condition is being evaluated, outermost first.
    pub(super) conditions_of: Vec<String>,
    /// How many fields with a condition the unknown values so far have.
    pub(super) refined_fields: usize,
    /// Whether a proof could follow each of these conditions.
    pub(super) knows_fields: bool,
    pub(super) obligations: Vec<Obligation>,
    pub(super) unsupported_reason: Option<String>,
    pub(super) cur_fn_name: String,
    pub(super) cur_fn_ret_ty: TypeExpr,
    pub(super) cur_fn_decreases: Option<Expr>,
    pub(super) entry_decreases_smt: Option<String>,
    pub(super) mode: Mode,
    /// Whether it evaluates an `ensures`, an invariant or the predicate of a type.
    pub(super) in_clause: bool,
}

/// What a proof knows about a run of the expression that it evaluates.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    /// It runs next, so each fault that it can have is an obligation.
    Runs,
    /// It has run without a fault, as the condition of a call that has returned.
    HasRun,
    /// It never runs, as an invariant that only a proof has. It counts in unbounded integers.
    Ghost,
    /// The calculation of a measure. It counts in unbounded integers, but it must have a value.
    Measure,
    /// An operand of `Measure`, such as an element or a call, which the program could run.
    MeasureOperand,
}

/// Whether `expr` is a step of the calculation of a measure, which has no limit. Any other value in
/// it must fit in a machine word, so the steps to that value have the obligations of the body.
fn is_counted(expr: &Expr) -> bool {
    match expr {
        Expr::Binary { op, .. } => !matches!(op, BinOp::And | BinOp::Or),
        Expr::Unary { op, .. } => *op == UnaryOp::Neg,
        Expr::Old(..) => true,
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => then_blk.stmts.is_empty() && else_blk.stmts.is_empty(),
        _ => false,
    }
}

impl<'a> SmtBuilder<'a> {
    /// Adds to `state` what `condition` assumes about the start of the function, but leaves out
    /// what depends on a value that a proof does not follow, and adds it to `left_out`. Returns
    /// whether that was nothing.
    pub(super) fn assume_at_entry(
        &mut self,
        state: &mut SymState,
        left_out: &mut Vec<String>,
        condition: impl FnOnce(&mut Self, &mut SymState) -> Option<()>,
    ) -> bool {
        let earlier = self.unsupported_reason.take();
        let mut next = state.clone();
        let known = self.in_mode(Mode::HasRun, |this| condition(this, &mut next));
        let reason = std::mem::replace(&mut self.unsupported_reason, earlier);
        if known.is_none() || reason.is_some() {
            return false;
        }
        let learned = next.assumptions.split_off(state.assumptions.len());
        let (unknown, followed): (Vec<_>, Vec<_>) = learned
            .into_iter()
            .partition(|fact| self.symbols.mentions_untracked(fact));
        next.assumptions.extend(followed);
        *state = next;
        let knows_all = unknown.is_empty();
        left_out.extend(unknown);
        knows_all
    }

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
            SymVal::Text { id, len } => SymVal::Text {
                id: self.symbols.short("Int", id),
                len: self.symbols.short("Int", len),
            },
            SymVal::Vec {
                arr,
                len,
                ty_name,
                elem_ty,
                shared,
            } => SymVal::Vec {
                arr: if arr.is_empty() {
                    arr
                } else {
                    self.symbols.short(INT_ARRAY, arr)
                },
                len: self.symbols.short("Int", len),
                ty_name,
                elem_ty,
                shared,
            },
            SymVal::Map {
                vals,
                has,
                len,
                ty_name,
                val_ty,
                shared,
            } => SymVal::Map {
                vals: if vals.is_empty() {
                    vals
                } else {
                    self.symbols.short(INT_ARRAY, vals)
                },
                has: self.symbols.short("(Array Int Bool)", has),
                len: self.symbols.short("Int", len),
                ty_name,
                val_ty,
                shared,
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
            (SymVal::Text { id: a, len: m }, SymVal::Text { id: b, len: n }) => {
                self.short(SymVal::Text {
                    id: ite(&a, &b),
                    len: ite(&m, &n),
                })
            }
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
                    shared: s1,
                },
                SymVal::Vec {
                    arr: a2,
                    len: l2,
                    ty_name: t2,
                    shared: s2,
                    ..
                },
            ) if t1 == t2 => {
                let arr = if a1 == a2 {
                    a1
                } else {
                    self.symbols.short(INT_ARRAY, ite(&a1, &a2))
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
                    shared: s1 || s2,
                }
            }
            (
                SymVal::Map {
                    vals: v1,
                    has: h1,
                    len: l1,
                    ty_name: t1,
                    val_ty: vt1,
                    shared: s1,
                },
                SymVal::Map {
                    vals: v2,
                    has: h2,
                    len: l2,
                    val_ty: vt2,
                    shared: s2,
                    ..
                },
            ) if vt1 == vt2 => {
                let vals = if v1 == v2 {
                    v1
                } else {
                    self.symbols.short(INT_ARRAY, ite(&v1, &v2))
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
                    shared: s1 || s2,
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

    /// Evaluates something in `mode`.
    pub(super) fn in_mode<T>(&mut self, mode: Mode, eval: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.mode, mode);
        let result = eval(self);
        self.mode = outer;
        result
    }

    /// Evaluates a clause that native code does not run. There a call that never ends stops
    /// nothing, so what is true after its return says nothing about the run.
    pub(super) fn as_clause<T>(&mut self, eval: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.in_clause, true);
        let result = eval(self);
        self.in_clause = outer;
        result
    }

    /// Refuses a call in a clause of a function that need not return.
    fn must_end(&mut self, callee: &str) -> Option<()> {
        if !self.in_clause || self.call_graph.ends(callee) {
            return Some(());
        }
        self.unsupported_reason = Some(if self.call_graph.clause_calls_itself(callee) {
            format!("a condition of `{callee}` calls `{callee}`")
        } else {
            format!(
                "a clause calls `{callee}`, which is not known to end: write `decreases` for it and for each loop that it can reach"
            )
        });
        None
    }

    /// Adds the obligation that `assertion` holds in `state`.
    pub(super) fn prove(
        &mut self,
        clause_label: String,
        fault_kind: String,
        assertion: String,
        suggestions: Vec<String>,
        state: &SymState,
    ) {
        self.obligations.push(Obligation {
            clause_label,
            fault_kind,
            path_conds: state.path_conds.clone(),
            assertion,
            extra_assumptions: state.assumptions.clone(),
            suggestions,
            inspect_exprs: state.inspect_exprs.clone(),
        });
    }

    /// A run gets past `state` only if `assertion` holds there.
    pub(super) fn require(
        &mut self,
        clause_label: String,
        fault_kind: String,
        assertion: String,
        suggestions: Vec<String>,
        state: &mut SymState,
    ) {
        match self.mode {
            Mode::Runs | Mode::Measure | Mode::MeasureOperand => {
                self.prove(clause_label, fault_kind, assertion, suggestions, state)
            }
            Mode::HasRun => state.assume(assertion),
            Mode::Ghost => {}
        }
    }

    /// `require` for the range of an integer, which a measure does not have.
    fn require_range(
        &mut self,
        label: &str,
        fault: &str,
        assertion: String,
        suggestion: String,
        state: &mut SymState,
    ) {
        if self.mode != Mode::Measure {
            self.require(
                format!("arithmetic safety: {label}"),
                format!("{fault} on {label}"),
                assertion,
                vec![suggestion],
                state,
            );
        }
    }

    /// `l op r` for `+`, `-` or `*`, which faults if the result does not fit its type. `sides`
    /// and `label` show the operands and the whole in the source.
    pub(super) fn arithmetic(
        &mut self,
        op: BinOp,
        (l, r): (SymVal, SymVal),
        sides: (&str, &str),
        label: &str,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let (l, r) = SymVal::same_int_ty(l, r);
        let term = format!("({} {} {})", op.as_str(), l.smt_expr()?, r.smt_expr()?);
        let signed = l.ty() == TypeExpr::I64;
        let (fault, assertion, suggestion) = match op {
            _ if signed => (
                "i64_overflow",
                format!("(let ((r! {term})) {})", i64_domain("r!")),
                "bound the operands so the result fits in i64".into(),
            ),
            BinOp::Sub => (
                "u64_underflow",
                format!("(>= {term} 0)"),
                format!("ensure {} >= {} before subtracting", sides.0, sides.1),
            ),
            BinOp::Add => (
                "u64_overflow",
                format!("(<= {term} {U64_MAX_STR})"),
                format!(
                    "add guard or precondition: {} <= {U64_MAX_STR} - {}",
                    sides.0, sides.1
                ),
            ),
            _ => (
                "u64_overflow",
                format!("(<= {term} {U64_MAX_STR})"),
                "bound multiplicands to prevent u64 overflow".into(),
            ),
        };
        self.require_range(label, fault, assertion, suggestion, state);
        let ty = if signed { TypeExpr::I64 } else { TypeExpr::U64 };
        Some(SymVal::Int(term, ty))
    }

    /// A `decreases` measure: `x + 1` stays a valid one for an `i64` `x`.
    pub(super) fn eval_measure(
        &mut self,
        measure: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        self.in_mode(Mode::Measure, |this| {
            this.eval_scalar(measure, state, initial)
        })
    }

    /// `v` stored under the declared type `ty`, so an integer literal does not stay unsigned and
    /// a negative number does not enter a place that is assumed to hold none.
    pub(super) fn conform(&mut self, v: SymVal, ty: &TypeExpr) -> SymVal {
        match ty {
            TypeExpr::I64 => v.into_i64(),
            TypeExpr::U64 | TypeExpr::Key(_) => match v.into_u64() {
                SymVal::Int(s, _) => SymVal::Int(s, ty.clone()),
                v => v,
            },
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.conform(v, inner),
            TypeExpr::Named(name) => match self.refinements.get(name) {
                Some(alias) => self.conform(v, &alias.base_ty),
                None if container_method_ty(name, "len").is_some() => {
                    self.conform_container(v, name)
                }
                None => v,
            },
            _ => v,
        }
    }

    /// Makes `fields` those of a new `owner`, which declares them.
    fn conform_fields(
        &mut self,
        owner: &str,
        fields: &mut BTreeMap<String, SymVal>,
        declared: Option<&Vec<FieldDef>>,
        state: &mut SymState,
    ) -> Option<()> {
        for f in declared.into_iter().flatten() {
            if let Some(v) = fields.remove(&f.name) {
                let v = self.conform(v, &f.ty);
                self.refine(None, &format!("{owner}.{}", f.name), &v, &f.ty, state)?;
                fields.insert(f.name.clone(), v);
            }
        }
        Some(())
    }

    /// Each stored byte, element or row occupies at least one byte. Even x86-64
    /// with five-level paging has only 56 user address bits, including reserved
    /// pages. This bounds existing storage, never a requested count or a range.
    fn any_len(
        &mut self,
        prefix: &str,
        human_prefix: &str,
        assumptions: &mut Vec<String>,
        inspect: &mut Vec<(String, String)>,
    ) -> String {
        let len = self.symbols.fresh(&format!("{prefix}.len"), "Int");
        assumptions.push(format!("(and (>= {len} 0) (< {len} {}))", 1u64 << 56));
        inspect.push((format!("{human_prefix}.len"), len.clone()));
        len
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
            TypeExpr::Fn { .. } => SymVal::Struct(ty.display(), BTreeMap::new()),
            TypeExpr::U64 | TypeExpr::Key(_) => {
                let name = self.symbols.fresh(prefix, "Int");
                assumptions.push(u64_domain(&name));
                inspect.push((human_prefix.to_string(), name.clone()));
                SymVal::Int(name, ty.clone())
            }
            TypeExpr::I64 => {
                let name = self.symbols.fresh(prefix, "Int");
                assumptions.push(i64_domain(&name));
                inspect.push((human_prefix.to_string(), name.clone()));
                SymVal::Int(name, TypeExpr::I64)
            }
            TypeExpr::Bool => {
                let name = self.symbols.fresh(prefix, "Bool");
                inspect.push((human_prefix.to_string(), name.clone()));
                SymVal::Bool(name)
            }
            TypeExpr::F64 if self.symbols.floats => {
                // Inspect the input bits, since an SMT NaN has no unique payload.
                let bits = self.symbols.fresh(prefix, "(_ BitVec 64)");
                inspect.push((human_prefix.to_string(), bits.clone()));
                fp::from_bits(&bits)
            }
            TypeExpr::F64 => SymVal::Opaque(TypeExpr::F64),
            TypeExpr::Str => {
                let id = self.symbols.fresh(prefix, "Int");
                let len = self.any_len(prefix, human_prefix, assumptions, inspect);
                SymVal::Text { id, len }
            }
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
                if vec_elem_ty(sname).is_some() || self.map_val_ty(sname).is_some() {
                    let len = self.any_len(prefix, human_prefix, assumptions, inspect);
                    let container = match self.any_vec(prefix, sname, len.clone()) {
                        None => self.any_map(prefix, sname, len),
                        vec => vec,
                    };
                    return container.expect("a vector or a map");
                }
                if sname == "StrBuf" || crate::verify::check::parse_map_kv_tys(sname).is_some() {
                    return SymVal::LengthOnly {
                        ty_name: sname.clone(),
                        len: self.any_len(prefix, human_prefix, assumptions, inspect),
                        shared: false,
                    };
                }
                let fields = self.structs.get(sname).map_or(&[][..], |s| &s.fields);
                let fields =
                    self.any_fields(sname, fields, (prefix, human_prefix), assumptions, inspect);
                SymVal::Struct(sname.clone(), fields)
            }
            TypeExpr::Typestate(ts_name, var_name) => {
                let variants = self.typestates.get(ts_name).map(|t| &t.variants);
                let variant = variants.and_then(|all| all.iter().find(|v| &v.name == var_name));
                let fields = variant.map_or(&[][..], |v| &v.fields);
                let fields = self.any_fields(
                    ts_name,
                    fields,
                    (prefix, human_prefix),
                    assumptions,
                    inspect,
                );
                SymVal::Variant(ts_name.clone(), var_name.clone(), fields)
            }
            TypeExpr::Union(_) => SymVal::Unit,
        }
    }

    /// A value for each of the `fields` of `owner`. Every engine checks the condition of a field
    /// where it stores one, so each value meets its condition.
    fn any_fields(
        &mut self,
        owner: &str,
        fields: &[FieldDef],
        (prefix, human_prefix): (&str, &str),
        assumptions: &mut Vec<String>,
        inspect: &mut Vec<(String, String)>,
    ) -> BTreeMap<String, SymVal> {
        let mut values = BTreeMap::new();
        for f in fields {
            let name = format!("{prefix}.{}", f.name);
            let human = format!("{human_prefix}.{}", f.name);
            let v = self.make_param_val(&name, &human, &f.ty, assumptions, inspect);
            if self.is_refined(&f.ty) {
                let mut state = SymState {
                    assumptions: std::mem::take(assumptions),
                    ..SymState::default()
                };
                let known = self.assume_at_entry(&mut state, &mut Vec::new(), |this, state| {
                    this.refine(Some(owner), &human, &v, &f.ty, state)
                });
                *assumptions = state.assumptions;
                self.refined_fields += 1;
                self.knows_fields &= known;
            }
            values.insert(f.name.clone(), v);
        }
        values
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
        key_expr: &Expr,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let ty = self.column_ty(table, field)?;
        let column = (table.to_string(), field.to_string());
        let initial = self.initial_columns.get(&column)?.clone();
        let now = state.tables.get(&column)?.clone();
        let initial_cell = self.select(&initial, key, state);
        let cell = self.select(&now, key, state);
        match ty {
            TypeExpr::U64 | TypeExpr::Key(_) | TypeExpr::I64 => {}
            TypeExpr::Bool => return Some(SymVal::Bool(cell)),
            _ => {
                let facts = &mut state.assumptions;
                let mut cell = self.untracked(|this| this.fresh_val_for_type(field, &ty, facts));
                cell.share();
                return Some(cell);
            }
        }
        if ty != TypeExpr::I64 {
            // Model selection and deduplication use the lowered key, as before.
            let raw = fmt::format_expr(key_expr);
            let label = format!("old({table}[{raw}].{field})");
            if !state.inspect_exprs.iter().any(|(l, _)| l == &label) {
                let human = self.label(key_expr);
                if human != raw || raw.contains("$local_") {
                    self.model_labels.insert(
                        label.clone(),
                        (format!("old({table}[{human}].{field})"), key_expr.span()),
                    );
                }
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
        let label = format!("{prefix}_{table}.{field}");
        let arr = if field == ROWS {
            let facts = &mut state.assumptions;
            self.any_len(&format!("{prefix}_{table}"), "", facts, &mut Vec::new())
        } else if let Some(ty) = self.column_ty(table, field) {
            match int_range(&ty) {
                Some(range) => self.symbols.fresh_array(&label, range),
                None => self.symbols.fresh(&label, column_sort(&ty)),
            }
        } else {
            return;
        };
        state
            .tables
            .insert((table.to_string(), field.to_string()), arr);
    }

    /// Forgets what `effects` may have changed. A variable still needs a value of its type, which
    /// is known if a proof covers the code that changed it.
    pub(super) fn havoc(
        &mut self,
        effects: &Effects,
        prefix: &str,
        state: &mut SymState,
    ) -> Option<()> {
        for names in &effects.aliases {
            let mut containers = names.iter().filter(|n| {
                effects.bound.contains(*n) || state.vars.get(*n).is_none_or(SymVal::holds_container)
            });
            if containers.nth(1).is_some() {
                for name in names {
                    if let Some(value) = state.vars.get_mut(name) {
                        value.share();
                    }
                }
            }
        }
        for place in &effects.named {
            if let Some(held) = current_place_mut(state, place) {
                held.share();
            }
        }
        let is_second_name = |name: &String| {
            let held = state.vars.get(name);
            effects.bound.contains(name) || held.is_none_or(|v| v.is_shared() || v.holds_nested())
        };
        if effects.contents.iter().any(is_second_name) {
            self.forget_shared(state);
        }
        let of_taken = |name: &&String| {
            let held = state.vars.get(*name);
            held.is_some_and(SymVal::holds_container)
        };
        let taken: Vec<_> = effects.taken.iter().filter(of_taken).collect();
        for name in effects.vars.iter().chain(taken) {
            let Some(old) = state.vars.get(name) else {
                continue;
            };
            let ty = match old.ty() {
                // The variable may hold another variant now.
                TypeExpr::Typestate(typestate, _) => TypeExpr::Named(typestate),
                ty => ty,
            };
            let is_shared = old.is_shared();
            let mut fresh =
                self.fresh_val_for_type(&format!("{prefix}_{name}"), &ty, &mut state.assumptions);
            if is_shared {
                fresh.share();
            }
            self.set_var(name, fresh, state)?;
        }
        for (table, field) in &effects.columns {
            self.havoc_column(table, field, prefix, state);
        }
        if effects.runs_handler {
            self.untracked(|this| this.havoc_tables(prefix, state));
        }
        Some(())
    }

    /// `havoc` for code that a proof covers.
    pub(super) fn havoc_proven(
        &mut self,
        effects: &Effects,
        prefix: &str,
        state: &mut SymState,
    ) -> Option<()> {
        self.in_mode(Mode::HasRun, |this| this.havoc(effects, prefix, state))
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

        let vars = state.vars.iter_mut().map(|(name, v)| {
            let sides = (then_state.vars.remove(name), other_state.vars.remove(name));
            (name, v, sides)
        });
        // A variable that is out of sight can have a container that a branch changed.
        let others = other_state.shadowed.drain(..);
        let sides = then_state.shadowed.drain(..).zip(others);
        let shadowed = state.shadowed.iter_mut().zip(sides);
        let shadowed = shadowed.filter_map(|((name, v, _), ((_, a, _), (_, b, _)))| {
            let v = v.as_mut()?;
            Some((&*name, v, (a, b)))
        });
        for (name, v, sides) in vars.chain(shadowed) {
            let (Some(a), Some(b)) = sides else {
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
        for ((column, a), b) in then_state.tables.iter().zip(other_state.tables.values()) {
            if a != b {
                let sort = match column.1.as_str() {
                    ROWS => "Int",
                    field => column_sort(&self.column_ty(&column.0, field)?),
                };
                let merged = self.symbols.short(sort, format!("(ite {cond} {a} {b})"));
                state.tables.insert(column.clone(), merged);
            } else {
                state.tables.insert(column.clone(), a.clone());
            }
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

    /// A value that no arm of a `match` takes is a fault, so the last arm must take what is left.
    fn require_match(&mut self, last: &MatchArm, taken: String, state: &mut SymState) {
        self.require(
            format!(
                "match covers every value: last arm `{}`",
                fmt::format_pattern(&last.pattern)
            ),
            "non_exhaustive_match".into(),
            taken,
            vec!["add a final `_ => ...` arm".into()],
            state,
        );
    }

    /// The value of a `match` whose earlier arms did not match.
    pub(super) fn eval_arms(
        &mut self,
        scrutinee: &SymVal,
        arms: &[MatchArm],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        if let SymVal::Variants(_, cases) = scrutinee {
            return self.match_variants(cases, arms, state, initial);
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
                    ..
                },
                SymVal::Variant(ts, held, _),
            ) if typestate == ts => {
                if variant != held {
                    return self.eval_arms(scrutinee, rest, state, initial);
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
                        state.bind(name, val.clone(), None);
                    }
                    let v = this.eval_expr(e, state, initial);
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
                    self.require_match(arm, cond, state);
                    return with_binds(self, &arm.body, state);
                }
                let (matched, rest_val) = self.fork(
                    &cond,
                    state,
                    |this, state| with_binds(this, &arm.body, state),
                    |this, state| this.eval_arms(scrutinee, rest, state, initial),
                )?;
                return self.either(&cond, matched, rest_val);
            }
            _ => return None,
        };
        let with_bound = |this: &mut Self, e: &Expr, state: &mut SymState| {
            let depth = state.shadowed.len();
            if let Some(name) = bound {
                state.bind(name, scrutinee.clone(), None);
            }
            let v = this.eval_expr(e, state, initial);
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
            self.require_match(arm, cond, state);
            return with_bound(self, &arm.body, state);
        }
        let (then, other) = self.fork(
            &cond,
            state,
            |this, state| with_bound(this, &arm.body, state),
            |this, state| this.eval_arms(scrutinee, rest, state, initial),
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
        self.make_param_val(prefix, prefix, ty, assumptions, &mut Vec::new())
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
        let term = self.eval_scalar(condition, state, initial);
        self.conditions_of.pop();
        term
    }

    /// Requires the predicate of `ty`, and of each alias that `ty` is made from, for `v` in
    /// `place`. The predicates belong to the declaration of `owner`, or to code that runs here.
    pub(super) fn refine(
        &mut self,
        owner: Option<&str>,
        place: &str,
        v: &SymVal,
        ty: &TypeExpr,
        state: &mut SymState,
    ) -> Option<()> {
        let alias = match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                return self.refine(owner, place, v, inner, state);
            }
            TypeExpr::Named(name) => self.refinements.get(name),
            _ => None,
        };
        let Some(alias) = alias else {
            return Some(());
        };
        self.refine(owner, place, v, &alias.base_ty, state)?;
        if matches!(alias.predicate, Expr::BoolLit(true, _)) {
            return Some(());
        }
        let mut inside = state.enter(BTreeMap::from([("self".into(), v.clone())]));
        let entry = inside.clone();
        let holds = self.as_clause(|this| match owner {
            Some(owner) => this.eval_condition(owner, &alias.predicate, &mut inside, &entry),
            None => this.eval_scalar(&alias.predicate, &mut inside, &entry),
        })?;
        let predicate = fmt::format_expr(&alias.predicate);
        self.require(
            format!("refinement `{}` on `{place}`: {predicate}", alias.name),
            format!("refinement_violated({})", alias.name),
            holds,
            vec![format!("ensure `{place}` satisfies `{predicate}`")],
            &mut inside,
        );
        state.assumptions = inside.assumptions;
        Some(())
    }

    fn eval_args(
        &mut self,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<Vec<SymVal>> {
        let mut lent = Vec::with_capacity(args.len());
        let mut values = Vec::with_capacity(args.len());
        for a in args {
            values.push(self.eval_expr(&a.expr, state, initial)?);
            lent.push(current_place(state, &a.expr).cloned());
        }
        for (a, lent) in args.iter().zip(&lent) {
            if current_place(state, &a.expr) != lent.as_ref() {
                self.unsupported_reason = Some(format!(
                    "a later argument changes `{}`, which is an argument of the same call",
                    self.label(&a.expr)
                ));
                return None;
            }
        }
        Some(values)
    }

    /// `values` as values of the types of `params`.
    fn conform_args(&mut self, params: &[Param], values: Vec<SymVal>) -> Vec<SymVal> {
        let args = params.iter().zip(values);
        args.map(|(p, v)| self.conform(v, &p.ty)).collect()
    }

    fn refine_args(
        &mut self,
        callee: &str,
        params: &[Param],
        args: &[SymVal],
        state: &mut SymState,
    ) -> Option<()> {
        for (p, v) in params.iter().zip(args) {
            let place = format!("{callee}({})", p.name);
            self.refine(Some(callee), &place, v, &p.ty, state)?;
        }
        Some(())
    }

    /// The function that `callee(..)` runs. A variable hides the function with its name.
    fn called_fn(&mut self, callee: &str, state: &SymState) -> Option<FnDef> {
        if state.vars.contains_key(callee) {
            self.unsupported_reason = Some(format!(
                "`{callee}` is a variable, and a proof does not follow a call of its value"
            ));
            return None;
        }
        let f = self.fns.get(callee)?;
        if is_element_drop(callee) {
            // It changes its first argument, and the call does not say so.
            self.unsupported_reason =
                Some("dropping what a container holds needs Tier 2 simulation".into());
            return None;
        }
        if !self.dropped.is_empty() && !f.type_params.is_empty() {
            self.unsupported_reason = Some(format!(
                "what the generic function `{callee}` drops needs Tier 2 simulation"
            ));
            return None;
        }
        Some(f.clone())
    }

    /// Foreign code can return anything that its C type holds, but it has no way to change a value
    /// of the program, other than the contents of a container.
    fn eval_extern_call(
        &mut self,
        f: &ExternFnDef,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let values = self.eval_args(args, state, initial)?;
        if values.iter().any(SymVal::holds_container)
            || f.params.iter().any(|p| p.mode != ParamMode::Read)
        {
            return None;
        }
        let signature = f.c_signature.as_ref()?;
        // A number has to fit a narrow C type as it is. Only a whole word is read as signed.
        let args = f.params.iter().zip(&signature.params).zip(values);
        let values: Vec<_> = args
            .map(|((p, c), v)| match c.range() {
                Some(_) => v,
                None => self.conform(v, &p.ty),
            })
            .collect();
        self.refine_args(&f.name, &f.params, &values, state)?;
        let facts = &mut state.assumptions;
        let result = self.untracked(|this| this.fresh_val_for_type(&f.name, &f.ret_ty, facts));
        if let (SymVal::Int(n, _), Some((least, most))) = (&result, signature.ret.range()) {
            let least = least.unsigned_abs();
            state.assume(format!("(and (<= (- {least}) {n}) (<= {n} {most}))"));
        }
        Some(result)
    }

    pub(super) fn eval_call_interprocedural(
        &mut self,
        callee: &str,
        args: &[CallArg],
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        if (callee == "secret" || callee == "taint") && args.len() == 1 {
            return self.eval_expr(&args[0].expr, state, initial);
        }
        match (callee, args) {
            ("assert", [holds]) => return self.eval_assert(&holds.expr, state, initial),
            ("assert_eq", [lhs, rhs]) => {
                let same = Expr::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(lhs.expr.clone()),
                    rhs: Box::new(rhs.expr.clone()),
                    span: lhs.expr.span(),
                };
                return self.eval_assert(&same, state, initial);
            }
            _ => {}
        }
        let types = self.types;
        if let (Some(f), false) = (types.extern_fn(callee), state.vars.contains_key(callee)) {
            return self.eval_extern_call(f, args, state, initial);
        }
        let callee_fn = self.called_fn(callee, state)?;
        let values = self.eval_args(args, state, initial)?;
        self.call_fn(&callee_fn, args, values, state)
    }

    /// An assertion stops a run where it is false, so it is an obligation, and a fact after it.
    fn eval_assert(
        &mut self,
        claim: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let holds = self.eval_scalar(claim, state, initial)?;
        let text = self.label(claim);
        self.require(
            format!("assertion: {text}"),
            "assertion_violated".into(),
            holds.clone(),
            vec![format!(
                "ensure `{text}` holds here, or correct the assertion"
            )],
            state,
        );
        if self.mode != Mode::Ghost {
            state.assume(holds);
        }
        Some(SymVal::Unit)
    }

    /// Requires each condition of `callee_fn` in `state`, where its parameters have their values.
    fn require_conditions(&mut self, callee_fn: &FnDef, state: &mut SymState) -> Option<()> {
        let callee = callee_fn.name.as_str();
        let entry = state.clone();
        for (ridx, req) in callee_fn.requires.iter().enumerate() {
            let rsmt = self.eval_condition(callee, req, state, &entry)?;
            let clause = fmt::format_expr(req);
            self.require(
                format!("call precondition `{callee}::requires[{ridx}]`: {clause}"),
                format!("callee_precondition_violated({callee})"),
                rsmt,
                vec![format!("ensure `{clause}` holds before calling `{callee}`")],
                state,
            );
        }
        Some(())
    }

    /// `values` are the values of `args`.
    fn call_fn(
        &mut self,
        callee_fn: &FnDef,
        args: &[CallArg],
        values: Vec<SymVal>,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let callee = callee_fn.name.as_str();
        let eval_args = self.conform_args(&callee_fn.params, values);

        // A contract says what is true after a run, and a measure never runs.
        if matches!(self.mode, Mode::Ghost | Mode::MeasureOperand)
            && !(callee_fn.requires.is_empty() && callee_fn.ensures.is_empty())
        {
            if self.mode == Mode::MeasureOperand {
                self.refine_args(callee, &callee_fn.params, &eval_args, state)?;
                let params = callee_fn.params.iter().map(|p| p.name.clone());
                let vars = params.zip(eval_args).collect();
                self.require_conditions(callee_fn, &mut state.enter_fn(&callee_fn.params, vars))?;
            }
            let assumptions = &mut state.assumptions;
            return Some(self.untracked(|this| {
                this.fresh_val_for_type(callee, &callee_fn.ret_ty, assumptions)
            }));
        }

        self.refine_args(callee, &callee_fn.params, &eval_args, state)?;

        // Verify termination measure (`decreases`) on recursive self-calls!
        let mut recursion_ends = false;
        if self.mode == Mode::Runs
            && callee == self.cur_fn_name
            && let (Some(dec_expr), Some(entry_dec)) = (
                self.cur_fn_decreases.clone(),
                self.entry_decreases_smt.clone(),
            )
        {
            let mut rec_state = state.clone();
            for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                rec_state.vars.insert(p.name.clone(), v.clone());
            }
            let rec_snap = rec_state.clone();
            if let Some(dsmt) = self.eval_measure(&dec_expr, &mut rec_state, &rec_snap) {
                let measure = fmt::format_expr(&dec_expr);
                self.prove(
                        format!("termination `decreases {measure}` at recursive call `{callee}`"),
                        format!("termination_not_decreasing({callee})"),
                        format!("(and (>= {dsmt} 0) (< {dsmt} {entry_dec}))"),
                        vec![format!(
                            "ensure recursive call to `{callee}` strictly decreases `{measure}` while keeping it >= 0"
                        )],
                        state,
                    );
            }
            recursion_ends = true;
        }
        let params = callee_fn.params.iter().map(|p| p.name.clone());
        let entry_vars: BTreeMap<_, _> = params.zip(eval_args).collect();

        // Case 1: Contract-bearing callee -> Modular Hoare-logic verification!
        if !callee_fn.requires.is_empty() || !callee_fn.ensures.is_empty() || recursion_ends {
            let effects = self.effects.of_signature(callee_fn);
            self.must_end(callee)?;
            self.cannot_reenter(callee, &effects)?;
            let mut pre_state = state.enter_fn(&callee_fn.params, entry_vars);

            // 1a. Verify every `requires` precondition of callee at this call site!
            self.require_conditions(callee_fn, &mut pre_state)?;

            // 1b. Construct post-call symbolic state constrained by callee's `ensures`
            let mut post_state = pre_state.clone();
            let pre_snap = pre_state.clone();
            self.havoc_proven(&effects, &format!("post_{callee}"), &mut post_state)?;

            let ret_val = self.fresh_val_for_type(
                &format!("ret_{}", callee),
                &callee_fn.ret_ty,
                &mut post_state.assumptions,
            );
            // The name of the result can hide a parameter, but only in `ensures`.
            let depth = post_state.shadowed.len();
            if let Some(ref bind) = callee_fn.ensures_bind {
                post_state.bind(bind, ret_val.clone(), None);
            }

            self.in_mode(Mode::HasRun, |this| {
                for ens in &callee_fn.ensures {
                    let holds = this.as_clause(|this| {
                        this.eval_condition(callee, ens, &mut post_state, &pre_snap)
                    })?;
                    post_state.assume(holds);
                }
                this.refine(
                    Some(callee),
                    "result",
                    &ret_val,
                    &callee_fn.ret_ty,
                    &mut post_state,
                )
            })?;
            post_state.leave_scope(depth);
            self.write_back(&callee_fn.params, args, post_state, state)?;
            return Some(ret_val);
        }

        // Case 2: Pure contract-less helper -> bounded symbolic inlining
        if self.inline_depth < 4 {
            let base_pc_len = state.path_conds.len();
            let saved_ret_ty = std::mem::replace(&mut self.cur_fn_ret_ty, callee_fn.ret_ty.clone());
            let previous_source = self.source;
            self.source = self.sources.get(drops::display_callee(callee_fn).as_ref());
            self.inline_depth += 1;
            let sub_state = state.enter_fn(&callee_fn.params, entry_vars.clone());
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
            self.source = previous_source;
            self.cur_fn_ret_ty = saved_ret_ty;
            complete?;

            if sub_paths.len() == 1 && !sub_paths[0].failed {
                let mut done = sub_paths.remove(0);
                done.leave_scope(0);
                let returned = done.return_val.take()?;
                self.write_back(&callee_fn.params, args, done, state)?;
                return Some(self.conform(returned, &callee_fn.ret_ty));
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
                if ok && let Some(res) = merged {
                    for a in extra_assumps {
                        if !state.assumptions.contains(&a) {
                            state.assumptions.push(a);
                        }
                    }
                    self.end_takes(&callee_fn.params, args, state);
                    return Some(res);
                }
            }
        }

        // Case 3: Multi-path (or deep) callee with a verified Refinement return type ->
        // modular refinement summary (callee's own return refinement is independently proven
        // by `verify_module`, while its parameter refinements were checked above).
        if self.is_refined(&callee_fn.ret_ty)
            && callee_fn.fails.is_empty()
            && !matches!(self.mode, Mode::Ghost | Mode::MeasureOperand)
        {
            let effects = self.effects.of_signature(callee_fn);
            self.must_end(callee)?;
            self.cannot_reenter(callee, &effects)?;
            let mut post_state = state.enter_fn(&callee_fn.params, entry_vars);
            self.havoc_proven(&effects, &format!("post_{callee}"), &mut post_state)?;
            let ret_val = self.fresh_val_for_type(
                &format!("ret_{}", callee),
                &callee_fn.ret_ty,
                &mut post_state.assumptions,
            );
            self.in_mode(Mode::HasRun, |this| {
                this.refine(
                    Some(callee),
                    "result",
                    &ret_val,
                    &callee_fn.ret_ty,
                    &mut post_state,
                )
            })?;
            self.write_back(&callee_fn.params, args, post_state, state)?;
            return Some(ret_val);
        }

        self.unsupported_reason = Some(format!(
            "multi-path uncontracted call `{}` requires contract or Tier 2 simulation",
            drops::display_callee(callee_fn)
        ));
        None
    }

    /// Refuses a call that can run the function under proof again, which has a measure only for
    /// its own calls. A caller chooses the handler of an effect, so that can call anything.
    fn cannot_reenter(&mut self, callee: &str, effects: &Effects) -> Option<()> {
        if self.mode != Mode::Runs || self.cur_fn_decreases.is_none() || callee == self.cur_fn_name
        {
            return Some(());
        }
        if effects.runs_handler {
            self.unsupported_reason = Some(format!(
                "the handler of an effect that `{callee}` uses may re-enter `{}` and cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                self.cur_fn_name
            ));
            return None;
        }
        if self.call_graph.fn_can_reach(callee, &self.cur_fn_name) {
            self.unsupported_reason = Some(format!(
                "mutual recursion through `{callee}` cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation"
            ));
            return None;
        }
        Some(())
    }

    /// Goes on in `state` after a call that ended in `done`, which holds the `mut` arguments.
    pub(super) fn write_back(
        &mut self,
        params: &[Param],
        args: &[CallArg],
        mut done: SymState,
        state: &mut SymState,
    ) -> Option<()> {
        state.tables = done.tables;
        state.assumptions = done.assumptions;
        state.inspect_exprs = done.inspect_exprs;
        for (p, arg) in params.iter().zip(args) {
            if p.mode != ParamMode::Mut {
                continue;
            }
            let Some((root, path)) = place_path(&arg.expr) else {
                // Nothing reads a new value again, but others can have the containers in it.
                let holds_container = |v: &SymVal| v.holds_container();
                if is_new_value(&arg.expr) && !done.vars.get(&p.name).is_none_or(holds_container) {
                    continue;
                }
                self.unsupported_reason = Some(format!(
                    "`mut {}` is not a variable or a field of one",
                    self.label(&arg.expr)
                ));
                return None;
            };
            let lent = current_place(state, &arg.expr)?.clone();
            let v = done.vars.remove(&p.name)?;
            let v = self.conform(v, &lent.ty());
            let v = self.changed(&lent, v, true, state);
            self.store(root, &path, v, state)?;
        }
        self.end_takes(params, args, state);
        Some(())
    }

    /// Forgets what a call with these `args` took.
    fn end_takes(&mut self, params: &[Param], args: &[CallArg], state: &mut SymState) {
        let args = params.iter().zip(args);
        for (_, arg) in args.filter(|(p, _)| p.mode == ParamMode::Take) {
            let mut reaches_others = false;
            for_each_place(&arg.expr, &mut |place| {
                let held = current_place(state, place);
                reaches_others |= held.is_some_and(|v| v.is_shared() || v.holds_nested());
            });
            if reaches_others {
                self.forget_shared(state);
            }
            self.give_away(&arg.expr, state);
        }
    }

    /// The value `v` of the only branch that runs, in an `if` of type `ty`. The other branch can
    /// make that type `i64`.
    pub(super) fn conform_branch(&mut self, v: SymVal, ty: Option<&TypeExpr>) -> Option<SymVal> {
        if v.ty() != TypeExpr::U64 {
            return Some(v);
        }
        Some(self.conform(v, ty?))
    }

    /// Whether the program declares the `method` that a call on `owner` runs. An operation of an
    /// effect has no body to declare.
    fn is_declared_method(&self, owner: &str, method: &str) -> bool {
        if self.tables.contains_key(owner) {
            return false;
        }
        let has = |owner: &str| {
            let key = (base_name(owner).to_string(), method.to_string());
            self.methods.contains_key(&key) && !self.types.is_effect(owner)
        };
        // A type parameter has the method of a trait, and each type has its own body for that.
        has(owner)
            || (builtins::lookup(owner, method, false).is_none()
                && builtins::lookup(owner, method, true).is_none()
                && !self.types.is_effect(owner)
                && self
                    .methods
                    .keys()
                    .any(|(of, name)| name == method && !self.types.is_effect(of)))
    }

    /// Follows the body of `Type.method`. `owner` is the type if there is no `receiver`. `None`
    /// without an `unsupported_reason` means that the program does not declare the method.
    fn eval_method_body(
        &mut self,
        owner: &str,
        receiver: Option<(&Expr, &SymVal)>,
        method: &str,
        args: &[CallArg],
        values: &[SymVal],
        state: &mut SymState,
    ) -> Option<SymVal> {
        let owner = match receiver.map(|(_, value)| value.ty()) {
            Some(TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _)) => owner,
            Some(ty) => ty.display(),
            None => owner.to_string(),
        };
        if !self.is_declared_method(&owner, method) {
            return None;
        }
        let (mut args, mut values) = (args.to_vec(), values.to_vec());
        let mut is_same = true;
        if let Some((place, value)) = receiver {
            is_same = current_place(state, place).is_none_or(|now| now == value);
            args.insert(0, CallArg::read(place.clone()));
            values.insert(0, value.clone());
        }
        let name = format!("{owner}.{method}");
        let known = self.fns.get(&name);
        let Some(f) = known.filter(|f| is_same && values.len() == f.params.len()) else {
            // What the body does is unknown, and that includes its faults. Only a call that has run
            // did not fault.
            if self.mode != Mode::HasRun && !self.prove_impls(&owner, method, &args, &values, state)
            {
                self.unsupported_reason =
                    Some(format!("a proof does not follow the method `{name}`"));
            }
            return None;
        };
        self.call_fn(f, &args, values, state)
    }

    /// Adds the obligations that no body of `param.method` has a fault, where `param` is a type
    /// parameter with a trait. Returns whether it could follow each of them.
    fn prove_impls(
        &mut self,
        param: &str,
        method: &str,
        args: &[CallArg],
        values: &[SymVal],
        state: &SymState,
    ) -> bool {
        let (impls, fns) = (self.impls, self.fns);
        let traits = self.bounds.iter().filter(|(of, _)| of == param);
        let bodies = traits.flat_map(|(_, name)| impls.get(&(name.clone(), method.to_string())));
        let bodies: Vec<_> = bodies.flatten().map(|name| fns.get(name)).collect();
        let is_param = BTreeSet::from([param.to_string()]);
        !bodies.is_empty()
            && bodies.into_iter().all(|f| {
                let Some(f) = f.filter(|f| f.params.len() == values.len()) else {
                    return false;
                };
                let mut run = state.clone();
                let values = f.params.iter().zip(values).map(|(p, v)| {
                    if !mentions_any(&v.ty(), &is_param) {
                        return v.clone();
                    }
                    let facts = &mut run.assumptions;
                    self.untracked(|this| this.fresh_val_for_type(&p.name, &p.ty, facts))
                });
                let values = values.collect();
                self.call_fn(f, args, values, &mut run).is_some()
            })
    }

    pub(super) fn label(&self, expr: &Expr) -> String {
        let text = fmt::format_expr(expr);
        let Some(body) = self.source else { return text };
        if !text.contains("__ax_") && !text.contains("__drop") {
            return text;
        }
        drops::original_expr(body, expr).map_or(text, fmt::format_expr)
    }

    // A missing translation must invalidate the whole proof, even if other
    // clauses on the same path generated valid obligations.
    pub(super) fn eval_scalar(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<String> {
        let term = self.eval_expr(expr, state, initial)?.smt_expr();
        if term.is_none() {
            self.unsupported_reason =
                Some(format!("expected an SMT scalar for `{}`", self.label(expr)));
        }
        term
    }

    pub(super) fn eval_expr(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        let value = if self.mode == Mode::Measure && !is_counted(expr) {
            self.in_mode(Mode::MeasureOperand, |this| {
                this.try_eval_expr(expr, state, initial)
            })
        } else {
            self.try_eval_expr(expr, state, initial)
        };
        let Some(value) = value else {
            if self.unsupported_reason.is_none() {
                self.unsupported_reason =
                    Some(format!("cannot translate `{}` to SMT", self.label(expr)));
            }
            return None;
        };
        // A variable or a field was there before, but any other expression makes a new owner.
        let is_place = matches!(expr, Expr::Var(..) | Expr::FieldAccess { .. });
        if !self.unwritten_drops.is_empty() && !is_place {
            self.own(&value.ty())?;
        }
        Some(self.short(value))
    }

    /// Notes that the function under proof owns a value of type `ty`. If the function is generic,
    /// its body does not say when it drops the value.
    pub(super) fn own(&mut self, ty: &TypeExpr) -> Option<()> {
        if !mentions_any(ty, &self.unwritten_drops) {
            return Some(());
        }
        self.unsupported_reason = Some(format!(
            "what a generic function does when it drops a `{}` needs Tier 2 simulation",
            ty.display()
        ));
        None
    }

    /// Notes that `?` leaves the function in `state`. Its body does not say what that drops.
    pub(super) fn leave_early(&mut self, state: &SymState) -> Option<()> {
        if self.dropped.is_empty() {
            return Some(());
        }
        let mut vars = state.vars.iter();
        let owner = vars.find(|(_, v)| mentions_any(&v.ty(), self.dropped));
        let Some((name, _)) = owner else {
            return Some(());
        };
        self.unsupported_reason = Some(format!(
            "whether `?` drops `{name}` when it leaves the function needs Tier 2 simulation"
        ));
        None
    }

    pub(super) fn try_eval_expr(
        &mut self,
        expr: &Expr,
        state: &mut SymState,
        initial: &SymState,
    ) -> Option<SymVal> {
        match expr {
            Expr::Comptime { expr: inner, span } => {
                let Some(n) = comptime_word(inner) else {
                    self.unsupported_reason = Some(
                        "comptime outside closed word arithmetic requires Tier 2 simulation".into(),
                    );
                    return None;
                };
                self.eval_expr(&Expr::IntLit(n.into(), *span), state, initial)
            }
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
            Expr::StrLit(text, _) => Some(self.symbols.literal(text)),
            Expr::UnitLit(_) => Some(SymVal::Unit),
            Expr::Hole { .. } => {
                self.unsupported_reason =
                    Some("function contains incomplete typed hole `?`".into());
                None
            }
            Expr::Var(name, _) => state.vars.get(name).cloned(),
            Expr::Old(inner, _) => {
                // The path that leads here is known, also about the values at the entry.
                let now = (state.vars.clone(), state.tables.clone());
                state.vars = initial.vars.clone();
                state.tables = initial.tables.clone();
                let val = self.eval_expr(inner, state, initial);
                (state.vars, state.tables) = now;
                val
            }
            Expr::Unary {
                op, expr: inner, ..
            } => {
                let v = self.eval_expr(inner, state, initial)?;
                if let SymVal::Float(term) = &v {
                    return (*op == UnaryOp::Neg)
                        .then(|| SymVal::Float(format!("(fp.neg {term})")));
                }
                match op {
                    UnaryOp::Not => Some(SymVal::Bool(format!("(not {})", v.smt_expr()?))),
                    UnaryOp::Neg if v.is_float_or_str() => self.fresh_val_of("opaque", expr, state),
                    UnaryOp::Neg
                        if let Expr::IntLit(n, _) = inner.as_ref()
                            && *n >= 0 =>
                    {
                        Some(SymVal::Int(format!("(- {n})"), TypeExpr::I64))
                    }
                    UnaryOp::Neg => {
                        let s = v.into_i64().smt_expr()?;
                        if op.can_fault(inner) {
                            let label = self.label(expr);
                            let advice =
                                format!("add precondition: {} != I64.MIN", self.label(inner));
                            let fits = format!("(not (= {s} {I64_MIN_STR}))");
                            self.require_range(&label, "i64_overflow", fits, advice, state);
                        }
                        Some(SymVal::Int(format!("(- {s})"), TypeExpr::I64))
                    }
                }
            }
            Expr::Binary {
                op: op @ (BinOp::And | BinOp::Or),
                lhs,
                rhs,
                ..
            } => {
                let l = self.eval_expr(lhs, state, initial)?.smt_expr()?;
                // The right side runs only if the left one leaves the result open.
                let (name, open) = if *op == BinOp::And {
                    ("and", l.clone())
                } else {
                    ("or", format!("(not {l})"))
                };
                let (r, ()) = self.fork(
                    &open,
                    state,
                    |this, state| this.eval_expr(rhs, state, initial),
                    |_, _| Some(()),
                )?;
                Some(SymVal::Bool(format!("({name} {l} {})", r.smt_expr()?)))
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let lv = self.eval_expr(lhs, state, initial)?;
                let rv = self.eval_expr(rhs, state, initial)?;
                if let (SymVal::Float(a), SymVal::Float(b)) = (&lv, &rv) {
                    return fp::binary(*op, a, b);
                }
                if let (BinOp::Eq | BinOp::Ne, Some(same)) = (op, same_text(&lv, &rv, state)) {
                    return Some(SymVal::Bool(if *op == BinOp::Eq {
                        same
                    } else {
                        format!("(not {same})")
                    }));
                }
                if lv.is_float_or_str() || rv.is_float_or_str() {
                    return self.fresh_val_of("opaque", expr, state);
                }
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                    let sides = (&*self.label(lhs), &*self.label(rhs));
                    let label = self.label(expr);
                    return self.arithmetic(*op, (lv, rv), sides, &label, state);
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
                    BinOp::Div | BinOp::Mod => {
                        let (name, fault) = match op {
                            BinOp::Div => ("division", "div_by_zero"),
                            _ => ("modulo", "mod_by_zero"),
                        };
                        let label = self.label(expr);
                        self.require(
                            format!("{name} safety: {label}"),
                            format!("{fault} on {label}"),
                            format!("(not (= {rs} 0))"),
                            vec![format!("add precondition: {} != 0", self.label(rhs))],
                            state,
                        );
                        let other_literal = rs.parse::<u64>().is_ok()
                            || rs
                                .strip_prefix("(- ")
                                .is_some_and(|n| n != "1)" && !n.contains(' '));
                        if num_ty == TypeExpr::I64 && !other_literal {
                            self.require_range(
                                &label,
                                "i64_overflow",
                                format!("(not (and (= {ls} {I64_MIN_STR}) (= {rs} (- 1))))"),
                                "bound the operands so the result fits in i64".into(),
                                state,
                            );
                        }
                        let smt_op = if *op == BinOp::Div { "div" } else { "mod" };
                        Some(SymVal::Int(truncating(smt_op, &num_ty, &ls, &rs), num_ty))
                    }
                    BinOp::Shl | BinOp::Shr => {
                        // Keep constant shifts in integer arithmetic. SMT div
                        // by a positive power of two rounds negative values
                        // down, which matches arithmetic right shift.
                        if let Expr::IntLit(k @ 0..=63, _) = rhs.as_ref() {
                            let factor = 1u64 << k;
                            return Some(if *op == BinOp::Shl {
                                SymVal::wrapped(num_ty, &format!("(* {ls} {factor})"))
                            } else {
                                SymVal::Int(format!("(div {ls} {factor})"), num_ty)
                            });
                        }
                        let (label, count) = (self.label(expr), self.label(rhs));
                        self.require(
                            format!("shift safety: {label}"),
                            format!("shift_range on {label}"),
                            format!("(and (<= 0 {rs}) (< {rs} 64))"),
                            vec![format!("add precondition: {count} < 64")],
                            state,
                        );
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
                        if *op == BinOp::BitAnd
                            && let Expr::IntLit(mask, _) = rhs.as_ref()
                            && *mask > 0
                            && *mask <= u64::MAX as i128
                            && (num_ty == TypeExpr::U64 || *mask <= i64::MAX as i128)
                            && (*mask & (*mask + 1)) == 0
                        {
                            return Some(SymVal::Int(format!("(mod {ls} {})", *mask + 1), num_ty));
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
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::And | BinOp::Or => {
                        unreachable!("handled above")
                    }
                }
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                // Handle TableIndex.field directly via SMT Array theory!
                if let Expr::TableIndex { table, key, .. } = inner.as_ref()
                    && self.tables.contains_key(table)
                {
                    let kval = self.eval_expr(key, state, initial)?;
                    let ksmt = kval.smt_expr()?;
                    let human_key = self.label(key);
                    self.require_row(table, &ksmt, &human_key, state)?;
                    return self.select_cell(table, field, &ksmt, key, state);
                }
                let base = self.eval_expr(inner, state, initial)?;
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
                    map.insert(k.clone(), self.eval_kept(v, state, initial)?);
                }
                let declared = self.structs.get(name).map(|s| &s.fields);
                self.conform_fields(name, &mut map, declared, state)?;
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
                    map.insert(k.clone(), self.eval_kept(v, state, initial)?);
                }
                let declared = self
                    .typestates
                    .get(typestate)
                    .and_then(|ts| ts.variants.iter().find(|v| &v.name == variant));
                self.conform_fields(variant, &mut map, declared.map(|v| &v.fields), state)?;
                Some(SymVal::Variant(typestate.clone(), variant.clone(), map))
            }
            Expr::Call { callee, args, .. } => {
                self.eval_call_interprocedural(callee, args, state, initial)
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                // Arguments may mutate this very receiver (e.g. v.push(v.pop())).
                // Read its current contents only after evaluating them, exactly once.
                let before = state.vars.get(receiver).cloned();
                let values = self.eval_args(args, state, initial)?;
                self.require_builtin(receiver, before.as_ref(), method, &values, state)?;
                if method == "from_bits"
                    && let [bits @ SymVal::Int(..)] = values.as_slice()
                {
                    match receiver.as_str() {
                        "I64" => return Some(bits.clone().into_i64()),
                        "U64" => return Some(bits.clone().into_u64()),
                        _ => {}
                    }
                }
                if !state.vars.contains_key(receiver)
                    && !self.is_declared_method(receiver, method)
                    && (method.starts_with("new") || method.starts_with("with_capacity"))
                {
                    let ty = self.types.expr_ty(expr, &state.var_tys());
                    if let Some(TypeExpr::Named(ty)) = ty
                        && let Some(empty) = self.empty_container(&ty)
                    {
                        return Some(empty);
                    }
                }
                if let Some(recv_val @ (SymVal::Vec { .. } | SymVal::Map { .. })) =
                    state.vars.get(receiver).cloned()
                {
                    let values = values.clone();
                    if let Some((ret_val, updated)) =
                        self.container_method(recv_val, receiver, method, args, state, values)
                    {
                        if let Some(next_recv) = updated {
                            let old = state.vars.get(receiver)?.clone();
                            let next_recv = self.changed(&old, next_recv, false, state);
                            self.store(receiver, &[], next_recv, state)?;
                        }
                        return Some(ret_val);
                    }
                }
                let recv_val = state.vars.get(receiver).cloned();
                if recv_val != before {
                    // Only the methods of a container take what the arguments leave.
                    self.unsupported_reason = Some(format!(
                        "an argument changes `{receiver}`, which is the receiver of the same call"
                    ));
                    return None;
                }
                if recv_val.is_none() && self.tables.contains_key(receiver) {
                    match method.as_str() {
                        "len" => return self.table_len(receiver, state),
                        "insert" => {
                            args.iter().for_each(|a| self.give_away(&a.expr, state));
                            return self.insert_row(receiver, values, state);
                        }
                        _ => {}
                    }
                }
                if receiver == builtins::TEXT
                    && let Some(byte) = self.text_byte(method, args, &values, state)
                {
                    return Some(byte);
                }
                if recv_val.is_some() || receiver == "Str" {
                    let texts: Vec<_> = recv_val.iter().chain(&values).collect();
                    if let Some(v) = text_method(method, &texts, state) {
                        return Some(v);
                    }
                }
                let place = Expr::Var(receiver.clone(), expr.span());
                let known = recv_val.as_ref().map(|value| (&place, value));
                if let Some(v) =
                    self.eval_method_body(receiver, known, method, args, &values, state)
                {
                    return Some(v);
                }
                if self.unsupported_reason.is_some() {
                    return None;
                }
                let effects = self.call_method(receiver, recv_val, method, args, values, state)?;
                self.untracked(|this| this.havoc(&effects, method, state))?;
                self.fresh_val_of(method, expr, state)
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                if method == "sum"
                    && args.is_empty()
                    && let Expr::MethodCall {
                        receiver: owner,
                        method: ctor,
                        args: bounds,
                        ..
                    } = receiver.as_ref()
                    && owner == "Range"
                    && ctor == "new"
                    && !state.vars.contains_key(owner)
                {
                    let [first, end] = self.eval_args(bounds, state, initial)?.try_into().ok()?;
                    return self.range_sum(first, end, state);
                }
                if method == "count"
                    && args.is_empty()
                    && let Some(count) = self.occurrence_count(receiver, state)
                {
                    return Some(count);
                }
                if let Some(query) = self.range_query(receiver, method, args, state, initial) {
                    return Some(query);
                }
                // A specification view projects the current symbolic array.
                if let Some(name) = view_receiver(receiver, method, args)
                    && let Some(SymVal::Vec { .. } | SymVal::Map { .. }) = state.vars.get(name)
                {
                    let values = self.eval_args(args, state, initial)?;
                    let (value, _) = self.container_method(
                        state.vars.get(name)?.clone(),
                        name,
                        method,
                        args,
                        state,
                        values,
                    )?;
                    return Some(value);
                }
                let recv_val = self.eval_expr(receiver, state, initial)?;
                let values = self.eval_args(args, state, initial)?;
                self.require_builtin("", Some(&recv_val), method, &values, state)?;
                if matches!(recv_val, SymVal::Vec { .. } | SymVal::Map { .. }) {
                    let label = match method.as_str() {
                        "get" | "get_unchecked" | "set" | "set_unchecked" => self.label(receiver),
                        _ => fmt::format_expr(receiver),
                    };
                    if let Some((ret_val, updated)) = self.container_method(
                        current_place(state, receiver).unwrap_or(&recv_val).clone(),
                        &label,
                        method,
                        args,
                        state,
                        values.clone(),
                    ) {
                        if let Some(next_recv) = updated {
                            // The change of a computed container can be seen elsewhere, too.
                            let (root, path) = place_path(receiver)?;
                            let next_recv = self.changed(&recv_val, next_recv, false, state);
                            self.store(root, &path, next_recv, state)?;
                        }
                        return Some(ret_val);
                    }
                }
                if let Some(v) = text_method(method, &[&recv_val], state) {
                    return Some(v);
                }
                let known = Some((receiver.as_ref(), &recv_val));
                if let Some(v) = self.eval_method_body("", known, method, args, &values, state) {
                    return Some(v);
                }
                if self.unsupported_reason.is_some() {
                    return None;
                }
                let root = root_var(receiver).unwrap_or("");
                let effects =
                    self.call_method(root, Some(recv_val), method, args, values, state)?;
                self.untracked(|this| this.havoc(&effects, method, state))?;
                if let (true, Some((root, path))) =
                    (effects.vars.contains(root), place_path(receiver))
                {
                    let changed = current_place(state, receiver)?.clone();
                    self.store(root, &path, changed, state)?;
                }
                self.fresh_val_of(method, expr, state)
            }
            Expr::VecLit { elems, .. } => {
                let ty = match self.types.expr_ty(expr, &state.var_tys()) {
                    Some(TypeExpr::Named(name)) => name,
                    _ => "Vec".into(),
                };
                let mut values = Vec::with_capacity(elems.len());
                for e in elems {
                    let value = self.eval_binding(e, state, initial)?;
                    self.byte_fits(&value, &self.label(e), &ty, state)?;
                    values.push(value);
                }
                self.vec_of(&ty, values)
            }
            // The parts run, but a proof does not follow their text.
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.eval_expr(e, state, initial)?;
                    }
                }
                self.fresh_val_of("text", expr, state)
            }
            Expr::TableIndex { table, key, .. } if !self.tables.contains_key(table) => {
                let kv = self.eval_expr(key, state, initial)?;
                let container = state.vars.get(table)?.clone();
                self.read_elem(&container, table, key, kv, state)
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, state, initial)
            }
            Expr::Try { expr: inner, .. } => {
                let v = self.eval_expr(inner, state, initial)?;
                // Only a statement boundary can propagate a conditional early return.
                self.split_try_val(v)?.ok()
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let held = self.eval_expr(scrutinee, state, initial)?;
                let v = self.eval_arms(&held, arms, state, initial)?;
                if v.ty() != TypeExpr::U64 {
                    return Some(v);
                }
                // An arm that cannot run was not evaluated, but it can make the result `i64`.
                let ty = self.types.match_ty(scrutinee, arms, &state.var_tys())?;
                Some(self.conform(v, &ty))
            }
            Expr::TierRpc { body, .. } => match &body.tail {
                _ if !body.stmts.is_empty() => None,
                Some(tail) => self.eval_binding(tail, state, initial),
                None => Some(SymVal::Unit),
            },
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                // Nobody reads the old name after a `take`, so the value has one name again.
                if let Some(value) = expr.taken() {
                    return self.eval_expr(value, state, initial);
                }
                if matches!(**cond, Expr::BoolLit(true, _)) {
                    let ty = self.types.expr_ty(expr, &state.var_tys());
                    let v = self.eval_block(then_blk, state, initial)?;
                    return self.conform_branch(v, ty.as_ref());
                }
                // Only the tails are translated. A statement could return, assign or fail.
                if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
                    return None;
                }
                let mode = match self.mode {
                    Mode::Measure => Mode::MeasureOperand,
                    mode => mode,
                };
                let c = self.in_mode(mode, |this| this.eval_expr(cond, state, initial))?;
                let c = c.smt_expr()?;
                let (then_tail, else_tail) = (then_blk.tail.as_ref()?, else_blk.tail.as_ref()?);
                let (then, other) = self.fork(
                    &c,
                    state,
                    |this, state| this.eval_expr(then_tail, state, initial),
                    |this, state| this.eval_expr(else_tail, state, initial),
                )?;
                self.either(&c, then, other)
            }
            _ => {
                self.unsupported_reason = Some(format!(
                    "expression '{}' requires Tier 2 simulation",
                    self.label(expr)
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
        if let Expr::Call { callee, args, .. } = inner
            && self.inline_depth < 4
            && callee != &self.cur_fn_name
            && let Some(callee_fn) = self.called_fn(callee, cur)
            && callee_fn.requires.is_empty()
            && callee_fn.ensures.is_empty()
            && callee_fn.fails.is_empty()
            && self.types.classify_try_ty(&callee_fn.ret_ty).is_some()
        {
            let eval_args = self.eval_args(args, cur, initial)?;
            let eval_args = self.conform_args(&callee_fn.params, eval_args);
            self.refine_args(callee, &callee_fn.params, &eval_args, cur)?;
            let params = callee_fn.params.iter().map(|p| p.name.clone());
            let entry_vars: BTreeMap<_, _> = params.zip(eval_args).collect();
            let saved_ret_ty = std::mem::replace(&mut self.cur_fn_ret_ty, callee_fn.ret_ty.clone());
            let previous_source = self.source;
            self.source = self.sources.get(drops::display_callee(&callee_fn).as_ref());
            self.inline_depth += 1;
            let sub_state = cur.enter_fn(&callee_fn.params, entry_vars);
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
            self.source = previous_source;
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
                    next.path_conds = std::mem::take(&mut p.path_conds);
                    let returned = p.return_val.take()?;
                    self.write_back(&callee_fn.params, args, p, &mut next)?;
                    let rv = self.conform(returned, &callee_fn.ret_ty);
                    out.push((next, rv));
                }
                return Some(out);
            }
            // The arguments have already been evaluated. Never execute them twice.
            self.unsupported_reason = Some(format!("unsupported return paths in `{callee}?`"));
            return None;
        }
        let v = self.eval_expr(inner, cur, initial)?;
        Some(vec![(cur.clone(), v)])
    }

    /// What `value?` gives: `Ok(v)` goes on with `v`, and `Err(v)` returns `v` at once. `None` if
    /// the constructor of `value` is not known.
    pub(super) fn split_try_val(&self, value: SymVal) -> Option<Result<SymVal, SymVal>> {
        let ty = match value.ty() {
            TypeExpr::Typestate(name, _) => TypeExpr::Named(name),
            ty => ty,
        };
        let Some(kind) = self.types.classify_try_ty(&ty) else {
            // The callee can `fail`, but it has returned.
            return Some(Ok(value));
        };
        let SymVal::Variant(_, variant, mut fields) = value else {
            return None;
        };
        let returned = self.types.classify_try_ty(&self.cur_fn_ret_ty)?;
        Some(match (kind, returned, variant.as_str()) {
            (TryKind::Option { some_field, .. }, TryKind::Option { .. }, "Some") => {
                Ok(fields.remove(&some_field)?)
            }
            (TryKind::Option { .. }, TryKind::Option { enum_name, .. }, "None") => {
                Err(SymVal::Variant(enum_name, variant, BTreeMap::new()))
            }
            (TryKind::Result { ok_field, .. }, TryKind::Result { .. }, "Ok") => {
                Ok(fields.remove(&ok_field)?)
            }
            (
                TryKind::Result { err_field, .. },
                TryKind::Result {
                    enum_name,
                    err_field: returned_field,
                    ..
                },
                "Err",
            ) => {
                let error = BTreeMap::from([(returned_field, fields.remove(&err_field)?)]);
                Err(SymVal::Variant(enum_name, variant, error))
            }
            _ => return None,
        })
    }

    /// Requires the refinements of the parameters of a method, and returns what it may change.
    /// `root` is the variable that owns `receiver`, or the type in `Type.method(..)`.
    fn call_method(
        &mut self,
        root: &str,
        receiver: Option<SymVal>,
        method: &str,
        args: &[CallArg],
        values: Vec<SymVal>,
        state: &mut SymState,
    ) -> Option<Effects> {
        for (arg, value) in args.iter().zip(&values) {
            self.not_shared(&arg.expr, value)?;
            self.give_away(&arg.expr, state);
        }
        let receiver_ty = receiver.as_ref().map(SymVal::ty);
        if method == "get"
            && receiver_ty
                .as_ref()
                .is_some_and(|ty| self.get_needs_key(ty))
        {
            self.unsupported_reason = Some(containers::unknown_key(root));
            return None;
        }
        let effects = self
            .effects
            .of_method_call(root, receiver_ty.as_ref(), method, args);
        if self.mode == Mode::Runs
            && self.cur_fn_decreases.is_some()
            && (effects.runs_handler || self.call_graph.method_can_reach(method, &self.cur_fn_name))
        {
            self.unsupported_reason = Some(format!(
                "indirect call `{root}.{method}` may re-enter `{}` and cannot be proven terminating by single-function `decreases`; falling back to Tier 2 simulation",
                self.cur_fn_name
            ));
            return None;
        }
        let owner = match &receiver_ty {
            Some(TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _)) => base_name(owner),
            Some(_) => "",
            None => base_name(root),
        };
        let methods = self.methods;
        let key = (owner.to_string(), method.to_string());
        let candidates: Vec<&Vec<Param>> = match methods.get(&key) {
            Some(known) => known.iter().collect(),
            // Without the type of the receiver it can be any method of this name.
            None if receiver.is_some() => {
                let same_name = methods.iter().filter(|((_, name), _)| name == method);
                same_name.flat_map(|(_, known)| known).collect()
            }
            None => Vec::new(),
        };
        let is_free = |params: &&Vec<Param>| !params.iter().any(|p| self.is_refined(&p.ty));
        if candidates.iter().all(is_free) {
            return Some(effects);
        }
        let [params] = candidates[..] else {
            self.unsupported_reason = Some(format!(
                "it is not known which `{method}` runs, and one of them has a refined parameter"
            ));
            return None;
        };
        let values: Vec<_> = receiver.into_iter().chain(values).collect();
        if values.len() != params.len() {
            return None;
        }
        let args = self.conform_args(params, values);
        self.refine_args(&format!("{owner}.{method}"), params, &args, state)?;
        Some(effects)
    }

    /// Whether not every value of the base type is a value of `ty`.
    fn is_refined(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.is_refined(inner),
            TypeExpr::Named(name) => self.refinements.get(name).is_some_and(|alias| {
                !matches!(alias.predicate, Expr::BoolLit(true, _))
                    || self.is_refined(&alias.base_ty)
            }),
            _ => false,
        }
    }
}

/// Whether `a` and `b` have the same text, if both are a `str`.
fn same_text(a: &SymVal, b: &SymVal, state: &mut SymState) -> Option<String> {
    let (SymVal::Text { id: a, len: m }, SymVal::Text { id: b, len: n }) = (a, b) else {
        return None;
    };
    let same = format!("(= {a} {b})");
    state.assume(format!("(=> {same} (= {m} {n}))"));
    // There is one empty text.
    state.assume(format!("(=> (= {m} {n} 0) {same})"));
    Some(same)
}

/// Text operations and length reads for containers with untracked contents.
pub(super) fn text_method(method: &str, args: &[&SymVal], state: &mut SymState) -> Option<SymVal> {
    match (method, args) {
        ("len", [SymVal::Text { len, .. } | SymVal::LengthOnly { len, .. }]) => {
            Some(SymVal::Int(len.clone(), TypeExpr::U64))
        }
        ("eq", [a, b]) => same_text(a, b, state).map(SymVal::Bool),
        _ => None,
    }
}

// Re-read only a variable or a chain of fields, never a computed receiver.
pub(super) fn current_place<'a>(state: &'a SymState, place: &Expr) -> Option<&'a SymVal> {
    match place {
        Expr::Var(name, _) => state.vars.get(name),
        Expr::FieldAccess { expr, field, .. } => match current_place(state, expr)? {
            SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => fields.get(field),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn current_place_mut<'a>(
    state: &'a mut SymState,
    place: &Expr,
) -> Option<&'a mut SymVal> {
    match place {
        Expr::Var(name, _) => state.vars.get_mut(name),
        Expr::FieldAccess { expr, field, .. } => match current_place_mut(state, expr)? {
            SymVal::Struct(_, fields) | SymVal::Variant(_, _, fields) => fields.get_mut(field),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `expr` is a value that a call returns or that a literal makes, or a field of one.
fn is_new_value(expr: &Expr) -> bool {
    match expr {
        Expr::FieldAccess { expr, .. } => is_new_value(expr),
        Expr::Call { callee, .. } => !matches!(callee.as_str(), "secret" | "taint"),
        _ => matches!(expr, Expr::StructLit { .. }),
    }
}

/// The variable and the fields in `x.a.b`.
fn place_path(place: &Expr) -> Option<(&str, Vec<&str>)> {
    match place {
        Expr::Var(root, _) => Some((root, Vec::new())),
        Expr::FieldAccess { expr, field, .. } => {
            let (root, mut path) = place_path(expr)?;
            path.push(field);
            Some((root, path))
        }
        _ => None,
    }
}
