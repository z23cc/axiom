use crate::ast::*;
use crate::check::{parse_channel_elem_ty, parse_map_kv_tys};
use crate::fmt;
use crate::z3_pool;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Debug, Clone)]
enum SymVal {
    Int(String, TypeExpr),
    Bool(String),
    Str,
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
            SymVal::Int(_, t) => t.clone(),
            SymVal::Bool(_) => TypeExpr::Bool,
            SymVal::Str => TypeExpr::Str,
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
}

/// `op` is `div` or `mod`. Signed division rounds toward zero, while SMT-LIB rounds so that
/// the remainder is never negative.
fn truncating(op: &str, ty: &TypeExpr, lhs: &str, rhs: &str) -> String {
    if *ty != TypeExpr::I64 {
        return format!("({op} {lhs} {rhs})");
    }
    format!("(let ((n! {lhs}) (d! {rhs})) (ite (>= n! 0) ({op} n! d!) (- ({op} (- n!) d!))))")
}

fn holds_i64(container: &str) -> bool {
    let elem = parse_map_kv_tys(container)
        .map(|(_, value)| value)
        .or_else(|| parse_channel_elem_ty(container));
    elem == Some(TypeExpr::I64) || container == "Vec<i64>"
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

#[derive(Debug, Clone)]
struct SymState {
    vars: BTreeMap<String, SymVal>,
    tables: BTreeMap<(String, String), String>, // (table, field) -> current SMT Array expr
    path_conds: Vec<String>,
    assumptions: Vec<String>,
    inspect_exprs: Vec<(String, String)>,
    terminated: bool,
    returned: bool,
    return_val: Option<SymVal>,
    failed: bool,
}

struct SmtBuilder<'a> {
    structs: &'a BTreeMap<String, StructDef>,
    tables: &'a BTreeMap<String, TableDef>,
    typestates: &'a BTreeMap<String, TypestateDef>,
    fns: &'a BTreeMap<String, FnDef>,
    refinements: &'a BTreeMap<String, RefinementTypeDef>,
    i64_methods: &'a BTreeSet<(String, String)>,
    decls: Vec<(String, String)>, // (sym_name, sort)
    decl_set: BTreeSet<String>,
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
    fn declare(&mut self, name: &str, sort: &str) {
        if self.decl_set.insert(name.to_string()) {
            self.decls.push((name.to_string(), sort.to_string()));
        }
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
                None if holds_i64(name) => SymVal::Struct(name.clone(), BTreeMap::new()),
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

    fn method_ret_ty(&self, receiver: &str, method: &str, state: &SymState) -> TypeExpr {
        let owner = match state.vars.get(receiver) {
            Some(SymVal::Struct(name, _) | SymVal::Variant(name, _, _)) => name,
            _ => receiver,
        };
        let reads_element = matches!(method, "get" | "get_unchecked" | "pop" | "sum" | "recv");
        if (reads_element && holds_i64(owner))
            || self
                .i64_methods
                .contains(&(owner.to_string(), method.to_string()))
        {
            TypeExpr::I64
        } else {
            TypeExpr::U64
        }
    }

    fn fresh_int(&mut self, prefix: &str, ty: TypeExpr, assumptions: &mut Vec<String>) -> SymVal {
        self.fresh_counter += 1;
        let name = format!("{}_{}", prefix, self.fresh_counter);
        self.declare(&name, "Int");
        match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => {
                assumptions.push(format!(
                    "(and (>= {} 0) (<= {} {}))",
                    name, name, U64_MAX_STR
                ));
            }
            TypeExpr::I64 => {
                assumptions.push(format!(
                    "(and (>= {} {}) (<= {} {}))",
                    name, I64_MIN_STR, name, I64_MAX_STR
                ));
            }
            _ => {}
        }
        SymVal::Int(name, ty)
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
                self.declare(prefix, "Int");
                assumptions.push(format!(
                    "(and (>= {} 0) (<= {} {}))",
                    prefix, prefix, U64_MAX_STR
                ));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), ty.clone())
            }
            TypeExpr::I64 => {
                self.declare(prefix, "Int");
                assumptions.push(format!(
                    "(and (>= {} {}) (<= {} {}))",
                    prefix, I64_MIN_STR, prefix, I64_MAX_STR
                ));
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Int(prefix.to_string(), TypeExpr::I64)
            }
            TypeExpr::Bool => {
                self.declare(prefix, "Bool");
                inspect.push((human_prefix.to_string(), prefix.to_string()));
                SymVal::Bool(prefix.to_string())
            }
            TypeExpr::F64 | TypeExpr::Str => SymVal::Str,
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
                        let f_smt = format!("{}__{}", prefix, f.name);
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
                            let f_smt = format!("{}__{}", prefix, f.name);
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

    fn init_table_column(
        &mut self,
        table: &str,
        field: &str,
        state: &mut SymState,
    ) -> (String, TypeExpr) {
        let fty = self
            .tables
            .get(table)
            .and_then(|t| t.fields.iter().find(|f| f.name == field))
            .map(|f| f.ty.clone())
            .unwrap_or(TypeExpr::U64);
        let key = (table.to_string(), field.to_string());
        if let Some(arr) = state.tables.get(&key) {
            return (arr.clone(), fty);
        }
        let arr_name = format!("tbl__{}__{}", table, field);
        let sort = match fty {
            TypeExpr::Bool => "(Array Int Bool)",
            _ => "(Array Int Int)",
        };
        self.declare(&arr_name, sort);
        state.tables.insert(key, arr_name.clone());
        (arr_name, fty)
    }

    fn fresh_val_for_type(
        &mut self,
        prefix: &str,
        ty: &TypeExpr,
        assumptions: &mut Vec<String>,
    ) -> SymVal {
        self.fresh_counter += 1;
        let sym_prefix = format!("{}_{}", prefix, self.fresh_counter);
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

        // Verify every refined parameter type at EVERY call site (both contracted and pure inlined)!
        if check_safety {
            for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                if let TypeExpr::Named(aname) = &p.ty {
                    if let Some(td) = self.refinements.get(aname) {
                        let mut rstate = state.clone();
                        rstate.vars.insert("self".into(), v.clone());
                        let rsnap = rstate.clone();
                        if let Some(rsmt) =
                            self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)
                        {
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
            }
        }

        // Verify termination measure (`decreases`) on recursive self-calls!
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
                if callee_fn.requires.is_empty() && callee_fn.ensures.is_empty() {
                    return Some(self.fresh_val_for_type(
                        &format!("rec_{}", callee),
                        &callee_fn.ret_ty,
                        &mut state.assumptions,
                    ));
                }
            }
        }

        // Case 1: Contract-bearing callee -> Modular Hoare-logic verification!
        if !callee_fn.requires.is_empty() || !callee_fn.ensures.is_empty() {
            let mut pre_state = SymState {
                vars: BTreeMap::new(),
                tables: state.tables.clone(),
                path_conds: state.path_conds.clone(),
                assumptions: state.assumptions.clone(),
                inspect_exprs: state.inspect_exprs.clone(),
                terminated: false,
                returned: false,
                return_val: None,
                failed: false,
            };
            for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                pre_state.vars.insert(p.name.clone(), v.clone());
            }

            // 1a. Verify every `requires` precondition of callee at this call site!
            if check_safety {
                let pre_snap = pre_state.clone();
                for (ridx, req) in callee_fn.requires.iter().enumerate() {
                    if let Some(rsmt) = self.eval_scalar(req, &mut pre_state, &pre_snap, false) {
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
                }
            }

            // 1b. Construct post-call symbolic state constrained by callee's `ensures`
            let mut post_state = pre_state.clone();
            let pre_snap = pre_state.clone();

            // Havoc `mut` parameters
            for (idx, p) in callee_fn.params.iter().enumerate() {
                if p.mode == ParamMode::Mut {
                    let fresh = self.fresh_val_for_type(
                        &format!("post_{}_{}", callee, p.name),
                        &p.ty,
                        &mut post_state.assumptions,
                    );
                    post_state.vars.insert(p.name.clone(), fresh.clone());
                    if let Some(arg) = args.get(idx) {
                        if let Expr::Var(vname, _) = &arg.expr {
                            state.vars.insert(vname.clone(), fresh);
                        }
                    }
                }
            }

            // Havoc tables declared in callee `uses` if referenced in state
            for eff in &callee_fn.uses {
                if let Some(tdef) = self.tables.get(eff) {
                    for col in &tdef.fields {
                        let key = (eff.clone(), col.name.clone());
                        if let std::collections::btree_map::Entry::Occupied(mut e) =
                            state.tables.entry(key.clone())
                        {
                            self.fresh_counter += 1;
                            let arr_name =
                                format!("post_tbl_{}_{}_{}", eff, col.name, self.fresh_counter);
                            let sort = match col.ty {
                                TypeExpr::Bool => "(Array Int Bool)",
                                _ => "(Array Int Int)",
                            };
                            self.declare(&arr_name, sort);
                            post_state.tables.insert(key, arr_name.clone());
                            e.insert(arr_name);
                        }
                    }
                }
            }

            let ret_val = self.fresh_val_for_type(
                &format!("ret_{}", callee),
                &callee_fn.ret_ty,
                &mut post_state.assumptions,
            );
            if let Some(ref bind) = callee_fn.ensures_bind {
                post_state.vars.insert(bind.clone(), ret_val.clone());
            }

            for ens in &callee_fn.ensures {
                if let Some(esmt) = self.eval_scalar(ens, &mut post_state, &pre_snap, false) {
                    post_state.assumptions.push(esmt);
                }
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
            let mut sub_state = SymState {
                vars: BTreeMap::new(),
                tables: state.tables.clone(),
                path_conds: state.path_conds.clone(),
                assumptions: state.assumptions.clone(),
                inspect_exprs: state.inspect_exprs.clone(),
                terminated: false,
                returned: false,
                return_val: None,
                failed: false,
            };
            for (p, v) in callee_fn.params.iter().zip(eval_args.iter()) {
                sub_state.vars.insert(p.name.clone(), v.clone());
            }
            let sub_init = sub_state.clone();
            let mut sub_paths = Vec::new();
            self.exec_stmts(
                &callee_fn.body.stmts,
                callee_fn.body.tail.as_deref(),
                sub_state,
                &sub_init,
                &mut sub_paths,
            );
            self.inline_depth -= 1;

            if sub_paths.len() == 1 && !sub_paths[0].failed {
                let done = sub_paths.remove(0);
                // Write back `mut` args and tables
                for (idx, p) in callee_fn.params.iter().enumerate() {
                    if p.mode == ParamMode::Mut {
                        if let (Some(arg), Some(nv)) = (args.get(idx), done.vars.get(&p.name)) {
                            if let Expr::Var(vname, _) = &arg.expr {
                                state.vars.insert(vname.clone(), nv.clone());
                            }
                        }
                    }
                }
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
        if value.is_none() && self.unsupported_reason.is_none() {
            self.unsupported_reason = Some(format!(
                "cannot translate `{}` to SMT",
                fmt::format_expr(expr)
            ));
        }
        value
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
            Expr::StrLit(_, _) => Some(SymVal::Str),
            Expr::UnitLit(_) => Some(SymVal::Unit),
            Expr::Hole { .. } => {
                self.unsupported_reason =
                    Some("function contains incomplete typed hole `?`".into());
                None
            }
            Expr::Var(name, _) => state.vars.get(name).cloned(),
            Expr::Old(inner, _) => {
                let mut old_snap = initial.clone();
                // Keep any newly declared table arrays synced
                for k in state.tables.keys() {
                    if !old_snap.tables.contains_key(k) {
                        old_snap
                            .tables
                            .insert(k.clone(), format!("tbl__{}__{}", k.0, k.1));
                    }
                }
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
            Expr::Binary { op, lhs, rhs, .. } => {
                let lv = self.eval_expr(lhs, state, initial, check_safety)?;
                let rv = self.eval_expr(rhs, state, initial, check_safety)?;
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
                    BinOp::And => Some(SymVal::Bool(format!("(and {} {})", ls, rs))),
                    BinOp::Or => Some(SymVal::Bool(format!("(or {} {})", ls, rs))),
                }
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                // Handle TableIndex.field directly via SMT Array theory!
                if let Expr::TableIndex { table, key, .. } = inner.as_ref() {
                    let kval = self.eval_expr(key, state, initial, check_safety)?;
                    let ksmt = kval.smt_expr()?;
                    let (arr, fty) = self.init_table_column(table, field, state);
                    let sel = format!("(select {} {})", arr, ksmt);
                    let init_arr = format!("tbl__{}__{}", table, field);
                    let init_sel = format!("(select {} {})", init_arr, ksmt);
                    // Assert valid u64/i64 domain on the initial table entry
                    match fty {
                        TypeExpr::U64 | TypeExpr::Key(_) => {
                            let dom = format!(
                                "(and (>= {} 0) (<= {} {}))",
                                init_sel, init_sel, U64_MAX_STR
                            );
                            if !state.assumptions.contains(&dom) {
                                state.assumptions.push(dom);
                            }
                            let label =
                                format!("old({}[{}].{})", table, fmt::format_expr(key), field);
                            if !state.inspect_exprs.iter().any(|(l, _)| l == &label) {
                                state.inspect_exprs.push((label, init_sel));
                            }
                            return Some(SymVal::Int(sel, fty));
                        }
                        TypeExpr::I64 => {
                            let dom = format!(
                                "(and (>= {} {}) (<= {} {}))",
                                init_sel, I64_MIN_STR, init_sel, I64_MAX_STR
                            );
                            if !state.assumptions.contains(&dom) {
                                state.assumptions.push(dom);
                            }
                            return Some(SymVal::Int(sel, TypeExpr::I64));
                        }
                        TypeExpr::Bool => return Some(SymVal::Bool(sel)),
                        _ => return Some(SymVal::Str),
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
                match receiver.as_str() {
                    "Clock" | "Rand" | "AuditLog" => {
                        Some(self.fresh_int("eff", TypeExpr::U64, &mut state.assumptions))
                    }
                    "Console" => Some(SymVal::Unit),
                    _ if method == "new" && holds_i64(receiver) => {
                        Some(SymVal::Struct(receiver.clone(), BTreeMap::new()))
                    }
                    _ => {
                        let ty = self.method_ret_ty(receiver, method, state);
                        Some(self.fresh_int("tbl_op", ty, &mut state.assumptions))
                    }
                }
            }
            Expr::Declassify { expr: inner, .. } | Expr::Sanitize { expr: inner, .. } => {
                self.eval_expr(inner, state, initial, check_safety)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let sval = self.eval_expr(scrutinee, state, initial, check_safety)?;
                for arm in arms {
                    match (&arm.pattern, &sval) {
                        (
                            Pattern::Variant {
                                typestate,
                                variant,
                                bind,
                            },
                            SymVal::Variant(st, sv, _),
                        ) if typestate == st && variant == sv => {
                            let mut arm_state = state.clone();
                            if let Some(b) = bind {
                                arm_state.vars.insert(b.clone(), sval.clone());
                            }
                            return self.eval_expr(
                                &arm.body,
                                &mut arm_state,
                                initial,
                                check_safety,
                            );
                        }
                        (Pattern::Bind(b), _) => {
                            let mut arm_state = state.clone();
                            arm_state.vars.insert(b.clone(), sval.clone());
                            return self.eval_expr(
                                &arm.body,
                                &mut arm_state,
                                initial,
                                check_safety,
                            );
                        }
                        (Pattern::Wildcard, _) => {
                            return self.eval_expr(&arm.body, state, initial, check_safety);
                        }
                        _ => {}
                    }
                }
                None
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
                let mut s1 = state.clone();
                s1.path_conds.push(c.clone());
                let mut s2 = state.clone();
                s2.path_conds.push(format!("(not {})", c));
                let t = then_blk
                    .tail
                    .as_ref()
                    .and_then(|e| self.eval_expr(e, &mut s1, initial, check_safety))?;
                let e = else_blk
                    .tail
                    .as_ref()
                    .and_then(|e| self.eval_expr(e, &mut s2, initial, check_safety))?;
                let (t, e) = SymVal::same_int_ty(t, e);
                match (&t, &e) {
                    (SymVal::Int(a, ty), SymVal::Int(b, _)) => {
                        Some(SymVal::Int(format!("(ite {} {} {})", c, a, b), ty.clone()))
                    }
                    (SymVal::Bool(a), SymVal::Bool(b)) => {
                        Some(SymVal::Bool(format!("(ite {} {} {})", c, a, b)))
                    }
                    _ => None,
                }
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

    fn exec_stmts(
        &mut self,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        state: SymState,
        initial: &SymState,
        out_paths: &mut Vec<SymState>,
    ) {
        if out_paths.len() > 48 {
            self.unsupported_reason = Some("path explosion limit reached (>48 paths)".into());
            return;
        }
        if state.terminated || self.unsupported_reason.is_some() {
            out_paths.push(state);
            return;
        }
        let Some((first, rest)) = stmts.split_first() else {
            let mut fin = state;
            if let Some(t) = tail {
                fin.return_val = self.eval_expr(t, &mut fin, initial, true);
            } else {
                fin.return_val = Some(SymVal::Unit);
            }
            fin.terminated = true;
            out_paths.push(fin);
            return;
        };

        let mut cur = state;
        match first {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(mut v) = self.eval_expr(value, &mut cur, initial, true) {
                    if let Some(ty) = ty {
                        v = self.conform(v, ty);
                    }
                    if let Some(TypeExpr::Named(aname)) = ty {
                        if let Some(td) = self.refinements.get(aname) {
                            let mut rstate = cur.clone();
                            rstate.vars.insert("self".into(), v.clone());
                            let rsnap = rstate.clone();
                            if let Some(rsmt) =
                                self.eval_scalar(&td.predicate, &mut rstate, &rsnap, false)
                            {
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
                    }
                    cur.vars.insert(name.clone(), v);
                }
                self.exec_stmts(rest, tail, cur, initial, out_paths);
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let Some(rhs_val) = self.eval_expr(value, &mut cur, initial, true) else {
                    return;
                };
                match target {
                    LValue::Var(vname, _) => {
                        let new_val = match op {
                            AssignOp::Assign => match cur.vars.get(vname) {
                                Some(old) => self.conform(rhs_val, &old.ty()),
                                None => rhs_val,
                            },
                            AssignOp::AddAssign | AssignOp::SubAssign => {
                                let Some(old_v) = cur.vars.get(vname).cloned() else {
                                    return;
                                };
                                let Some(nv) = self.apply_compound_assign(
                                    vname, &old_v, *op, &rhs_val, value, &cur,
                                ) else {
                                    return;
                                };
                                nv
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
                        let new_val = match op {
                            AssignOp::Assign => match &old_field {
                                Some(old) => self.conform(rhs_val, &old.ty()),
                                None => rhs_val,
                            },
                            AssignOp::AddAssign | AssignOp::SubAssign => {
                                let Some(ov) = old_field else { return };
                                let Some(nv) = self
                                    .apply_compound_assign(&label, &ov, *op, &rhs_val, value, &cur)
                                else {
                                    return;
                                };
                                nv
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
                        let Some(kval) = self.eval_expr(key, &mut cur, initial, true) else {
                            return;
                        };
                        let Some(ksmt) = kval.smt_expr() else { return };
                        let (arr, fty) = self.init_table_column(table, field, &mut cur);
                        let init_arr = format!("tbl__{}__{}", table, field);
                        let init_sel = format!("(select {} {})", init_arr, ksmt);
                        if matches!(fty, TypeExpr::U64 | TypeExpr::Key(_)) {
                            let dom = format!(
                                "(and (>= {} 0) (<= {} {}))",
                                init_sel, init_sel, U64_MAX_STR
                            );
                            if !cur.assumptions.contains(&dom) {
                                cur.assumptions.push(dom);
                            }
                            let label =
                                format!("old({}[{}].{})", table, fmt::format_expr(key), field);
                            if !cur.inspect_exprs.iter().any(|(l, _)| l == &label) {
                                cur.inspect_exprs.push((label, init_sel));
                            }
                        }
                        let cur_sel =
                            SymVal::Int(format!("(select {} {})", arr, ksmt), fty.clone());
                        let label = format!("{}[{}].{}", table, fmt::format_expr(key), field);
                        let new_val = match op {
                            AssignOp::Assign => self.conform(rhs_val, &fty),
                            AssignOp::AddAssign | AssignOp::SubAssign => {
                                let Some(nv) = self.apply_compound_assign(
                                    &label, &cur_sel, *op, &rhs_val, value, &cur,
                                ) else {
                                    return;
                                };
                                nv
                            }
                        };
                        if let Some(new_smt) = new_val.smt_expr() {
                            let updated = format!("(store {} {} {})", arr, ksmt, new_smt);
                            cur.tables.insert((table.clone(), field.clone()), updated);
                        }
                    }
                    LValue::Index { index, .. } => {
                        let _ = self.eval_expr(index, &mut cur, initial, true);
                    }
                }
                self.exec_stmts(rest, tail, cur, initial, out_paths);
            }
            Stmt::Return { value, .. } => {
                cur.return_val = match value {
                    Some(v) => self.eval_expr(v, &mut cur, initial, true),
                    None => Some(SymVal::Unit),
                };
                cur.terminated = true;
                cur.returned = true;
                out_paths.push(cur);
            }
            Stmt::Fail { .. } => {
                cur.terminated = true;
                cur.failed = true;
                out_paths.push(cur);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let Some(csmt) = self.eval_scalar(cond, &mut cur, initial, true) else {
                    return;
                };

                // Then branch
                let mut then_state = cur.clone();
                then_state.path_conds.push(csmt.clone());
                let mut then_mid = Vec::new();
                self.exec_stmts(&then_blk.stmts, None, then_state, initial, &mut then_mid);
                for mut ts in then_mid {
                    if ts.returned || ts.failed {
                        out_paths.push(ts);
                    } else {
                        ts.terminated = false;
                        ts.return_val = None;
                        self.exec_stmts(rest, tail, ts, initial, out_paths);
                    }
                }

                // Else branch
                let mut else_state = cur;
                else_state.path_conds.push(format!("(not {})", csmt));
                if let Some(eb) = else_blk {
                    let mut else_mid = Vec::new();
                    self.exec_stmts(&eb.stmts, None, else_state, initial, &mut else_mid);
                    for mut es in else_mid {
                        if es.returned || es.failed {
                            out_paths.push(es);
                        } else {
                            es.terminated = false;
                            es.return_val = None;
                            self.exec_stmts(rest, tail, es, initial, out_paths);
                        }
                    }
                } else {
                    self.exec_stmts(rest, tail, else_state, initial, out_paths);
                }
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
                    return;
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

                let mut modified = BTreeSet::new();
                collect_modified_vars_in_block(body, &mut modified);

                let mut ind_state = cur.clone();
                for vname in &modified {
                    if let Some(old_v) = ind_state.vars.get(vname).cloned() {
                        let fresh = self.fresh_val_for_type(
                            &format!("inv_{}", vname),
                            &old_v.ty(),
                            &mut ind_state.assumptions,
                        );
                        ind_state.vars.insert(vname.clone(), fresh);
                    }
                }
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

                let mut step_paths = Vec::new();
                self.exec_stmts(&body.stmts, None, ind_state, initial, &mut step_paths);
                for mut sp in step_paths {
                    if sp.returned || sp.failed {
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
                for vname in &modified {
                    if let Some(old_v) = post_loop.vars.get(vname).cloned() {
                        let fresh = self.fresh_val_for_type(
                            &format!("postloop_{}", vname),
                            &old_v.ty(),
                            &mut post_loop.assumptions,
                        );
                        post_loop.vars.insert(vname.clone(), fresh);
                    }
                }
                for inv in invariants {
                    if let Some(ismt) = self.eval_scalar(inv, &mut post_loop, initial, false) {
                        post_loop.assumptions.push(ismt);
                    }
                }
                if let Some(csmt) = self.eval_scalar(cond, &mut post_loop, initial, false) {
                    post_loop.path_conds.push(format!("(not {})", csmt));
                }
                self.exec_stmts(rest, tail, post_loop, initial, out_paths);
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
            }
            Stmt::ExprStmt { expr, .. } => {
                let _ = self.eval_expr(expr, &mut cur, initial, true);
                self.exec_stmts(rest, tail, cur, initial, out_paths);
            }
        }
    }

    fn apply_compound_assign(
        &mut self,
        lhs_label: &str,
        old_val: &SymVal,
        op: AssignOp,
        rhs_val: &SymVal,
        rhs_expr: &Expr,
        state: &SymState,
    ) -> Option<SymVal> {
        let ty = old_val.ty();
        let rhs_val = if ty == TypeExpr::I64 {
            rhs_val.clone().into_i64()
        } else {
            rhs_val.clone()
        };
        let ls = old_val.smt_expr()?;
        let rs = rhs_val.smt_expr()?;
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
                Some(self.checked(ty, res))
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
                Some(self.checked(ty, res))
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
    let _ = crate::opt::mono::monomorphize_generic_fns_with_bounds(&mut concrete);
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

    if contract_fns <= 1 {
        return fn_list.iter().map(|f| defs.verify(f)).collect();
    }

    // Parallel multi-core Z3 verification via `std::thread::scope` (zero external crates!)
    let workers = z3_pool::recommended_parallelism().min(fn_list.len());
    let chunk_size = fn_list.len().div_ceil(workers);
    let mut results = vec![None; fn_list.len()];
    let defs = &defs;

    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for (chunk_idx, chunk) in fn_list.chunks(chunk_size).enumerate() {
            let base = chunk_idx * chunk_size;
            handles.push(s.spawn(move || {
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
    /// Trait methods and effect operations that return `i64`, as (owner, name).
    i64_methods: BTreeSet<(String, String)>,
}

impl Definitions {
    pub(crate) fn new(m: &Module) -> Self {
        let mut defs = Self {
            structs: BTreeMap::new(),
            tables: BTreeMap::new(),
            typestates: BTreeMap::new(),
            fns: BTreeMap::new(),
            refinements: BTreeMap::new(),
            i64_methods: BTreeSet::new(),
        };
        let mut methods = Vec::new();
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
                    methods.extend(i.methods.iter().map(|f| (&i.target_ty, &f.name, &f.ret_ty)));
                }
                Item::Effect(e) => {
                    methods.extend(e.ops.iter().map(|op| (&e.name, &op.name, &op.ret_ty)));
                }
                Item::ExternFn(_) | Item::Test(_) | Item::Trait(_) => {}
            }
        }
        for (owner, name, ty) in methods {
            if defs.is_i64(ty) {
                defs.i64_methods.insert((owner.clone(), name.clone()));
            }
        }
        defs
    }

    fn is_i64(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::I64 => true,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.is_i64(inner),
            TypeExpr::Named(name) => self
                .refinements
                .get(name)
                .is_some_and(|alias| self.is_i64(&alias.base_ty)),
            _ => false,
        }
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
        i64_methods,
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
        i64_methods,
        decls: Vec::new(),
        decl_set: BTreeSet::new(),
        fresh_counter: 0,
        inline_depth: 0,
        obligations: Vec::new(),
        unsupported_reason: None,
        cur_fn_name: f.name.clone(),
        cur_fn_decreases: f.decreases.clone(),
        entry_decreases_smt: None,
        in_measure: false,
    };

    let mut init_state = SymState {
        vars: BTreeMap::new(),
        tables: BTreeMap::new(),
        path_conds: Vec::new(),
        assumptions: Vec::new(),
        inspect_exprs: Vec::new(),
        terminated: false,
        returned: false,
        return_val: None,
        failed: false,
    };

    for p in &f.params {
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
    builder.exec_stmts(
        &f.body.stmts,
        f.body.tail.as_deref(),
        init_state,
        &initial_snapshot,
        &mut completed_paths,
    );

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
        match check_obligation_with_z3(&builder.decls, ob) {
            Z3Outcome::Unsat => {
                proven += 1;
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

fn check_obligation_with_z3(decls: &[(String, String)], ob: &Obligation) -> Z3Outcome {
    let mut script = String::new();
    script.push_str("(set-option :produce-models true)\n");
    script.push_str("(set-option :rlimit 5000000)\n");
    for (name, sort) in decls {
        script.push_str(&format!("(declare-const {} {})\n", name, sort));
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

fn collect_modified_vars_in_block(blk: &Block, out: &mut BTreeSet<String>) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Assign {
                target: LValue::Var(n, _) | LValue::Field { base: n, .. },
                ..
            } => {
                out.insert(n.clone());
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_modified_vars_in_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_modified_vars_in_block(eb, out);
                }
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                collect_modified_vars_in_block(body, out);
            }
            _ => {}
        }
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
