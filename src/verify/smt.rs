mod bv;
mod containers;
mod eval;
mod fp;
mod octagon;
pub(crate) mod proof;
mod stmt;
mod symbols;
mod variants;
mod z3;

use eval::*;
use symbols::*;
use z3::*;

use crate::ast::*;
use crate::fmt;
use crate::frontend::fn_key::visit_strings;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::opt::generic_types::subst_fn_types;
use crate::verify::effects::{root_var, CallGraph, EffectScan, Effects, MethodTable};
use crate::verify::expr_ty::{base_name, container_method_ty, DeclaredTypes, VarTy};
use crate::z3_pool;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const U64_MAX_STR: &str = "18446744073709551615";
const I64_MIN_STR: &str = "(- 9223372036854775808)";
const I64_MAX_STR: &str = "9223372036854775807";
const TWO_63: &str = "9223372036854775808";
const TWO_64: &str = "18446744073709551616";
const MAX_PATHS: usize = 48;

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

/// `m` with stdlib types linked and every generic struct and enum replaced by its instances.
/// A proof needs the declared type of each field.
pub(crate) fn with_concrete_types(m: &Module) -> Cow<'_, Module> {
    let mut concrete = crate::stdlib::with_referenced_stdlib(m);
    if crate::opt::generic_types::has_generic_adts(&concrete) {
        monomorphize_generic_fns(concrete.to_mut(), OnUnknownType::KeepCall);
        crate::opt::generic_types::monomorphize_generic_types(concrete.to_mut());
    }
    rename_hiding_type_params(&mut concrete);
    concrete
}

/// In `fn f<T>` the name `T` is the parameter, also where the module declares a type `T`. Gives
/// such a parameter a name that no type can have, so that a name has one meaning in a proof.
fn rename_hiding_type_params(m: &mut Cow<'_, Module>) {
    let declared: BTreeSet<String> = m.items.iter().filter_map(type_name).cloned().collect();
    let hides = |f: &FnDef| f.type_params.iter().any(|p| declared.contains(p));
    let is_affected = |item: &Item| match item {
        Item::Fn(f) => hides(f),
        Item::Impl(i) => i.methods.iter().any(hides),
        _ => false,
    };
    if !m.items.iter().any(is_affected) {
        return;
    }
    for item in &mut m.to_mut().items {
        let fns = match item {
            Item::Fn(f) => std::slice::from_mut(f),
            Item::Impl(i) => &mut i.methods[..],
            _ => continue,
        };
        for f in fns.iter_mut().filter(|f| hides(f)) {
            let mut names = BTreeMap::new();
            for param in f.type_params.iter_mut().filter(|p| declared.contains(*p)) {
                let own = format!("{param}$");
                names.insert(param.clone(), TypeExpr::Named(own.clone()));
                *param = own;
            }
            subst_fn_types(f, &names);
        }
    }
}

fn type_name(item: &Item) -> Option<&String> {
    match item {
        Item::Struct(s) => Some(&s.name),
        Item::Table(t) => Some(&t.name),
        Item::Typestate(t) => Some(&t.name),
        Item::TypeAlias(t) => Some(&t.name),
        _ => None,
    }
}

pub fn verify_module(m: &Module) -> Vec<FnVerification> {
    let m = &*with_concrete_types(m);
    let functions: Vec<_> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some(f),
            _ => None,
        })
        .enumerate()
        .collect();
    let mut results = vec![None; functions.len()];
    verify_pending(m, &functions, &mut results);
    results
        .into_iter()
        .map(|v| v.expect("missing verification result"))
        .collect()
}

/// Only build the solver's definitions and reserve worker stacks for functions
/// that need a proof. The caller supplies the source order, including cache hits.
pub(super) fn verify_pending(
    m: &Module,
    functions: &[(usize, &FnDef)],
    results: &mut [Option<FnVerification>],
) -> usize {
    if functions.is_empty() {
        return 0;
    }
    let index = ObligationIndex::new(m);
    let mut pending = Vec::new();
    for &(idx, f) in functions {
        if index.needs_prover(f) {
            pending.push((idx, f));
        } else {
            results[idx] = Some(unchecked(f));
        }
    }
    if pending.is_empty() {
        return 0;
    }
    let defs = Definitions::new(m);
    let workers = z3_pool::recommended_parallelism().min(pending.len());
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        let defs = &defs;
        for chunk in pending.chunks(pending.len().div_ceil(workers)) {
            handles.push(spawn_prover(s, move || {
                chunk
                    .iter()
                    .map(|&(idx, f)| (idx, verify_fn(f, defs, None)))
                    .collect::<Vec<_>>()
            }));
        }
        for h in handles {
            for (idx, v) in h.join().expect("verification worker failed") {
                results[idx] = Some(v);
            }
        }
    });
    pending.len()
}

/// A thread that can prove long functions. A proof recurses once per statement, and the default
/// stack of a thread ends after less than a thousand.
fn spawn_prover<'scope, T: Send + 'scope>(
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

/// The names of the places whose type has a predicate. Code that puts a value into such a place
/// names the type, or the field, the column or the function that declares the place.
#[derive(Default)]
struct ObligationIndex<'a> {
    refinements: BTreeSet<&'a str>,
    places: BTreeSet<&'a str>,
}

impl<'a> ObligationIndex<'a> {
    fn new(m: &'a Module) -> Self {
        let mut index = Self::default();
        loop {
            let known = index.refinements.len();
            for item in &m.items {
                if let Item::TypeAlias(alias) = item {
                    let is_plain = matches!(alias.predicate, Expr::BoolLit(true, _));
                    if !is_plain || index.is_refined(&alias.base_ty) {
                        index.refinements.insert(&alias.name);
                    }
                }
            }
            if index.refinements.len() == known {
                break;
            }
        }
        if index.refinements.is_empty() {
            return index;
        }
        for item in &m.items {
            match item {
                Item::Struct(s) => index.add_fields(&s.fields),
                Item::Table(t) => index.add_fields(&t.fields),
                Item::Typestate(t) => t.variants.iter().for_each(|v| index.add_fields(&v.fields)),
                Item::Fn(f) => index.add_fn(f),
                Item::Impl(i) => i.methods.iter().for_each(|f| index.add_fn(f)),
                Item::TypeAlias(_)
                | Item::Effect(_)
                | Item::ExternFn(_)
                | Item::Test(_)
                | Item::Trait(_) => {}
            }
        }
        index
    }

    fn add_fields(&mut self, fields: &'a [FieldDef]) {
        for field in fields {
            if self.is_refined(&field.ty) {
                self.places.insert(&field.name);
            }
        }
    }

    fn add_fn(&mut self, f: &'a FnDef) {
        if f.params.iter().any(|p| self.is_refined(&p.ty)) {
            self.places.insert(&f.name);
        }
    }

    /// Whether `ty` itself has a predicate. One inside of `Vec<T>` is not checked.
    fn is_refined(&self, ty: &TypeExpr) -> bool {
        let mut found = false;
        visit_strings(ty, |name| found |= self.refinements.contains(name));
        found
    }

    fn needs_prover(&self, f: &FnDef) -> bool {
        !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
            || block_has_loop_contract(&f.body)
            || (!self.refinements.is_empty() && self.fills_refined_place(f))
    }

    fn fills_refined_place(&self, f: &FnDef) -> bool {
        let mut found = false;
        visit_strings(f, |text| {
            let mut names = text.split(|c| !is_name_char(c));
            found |=
                self.refinements.contains(text) || names.any(|name| self.places.contains(name));
        });
        found
    }
}

fn unchecked(f: &FnDef) -> FnVerification {
    FnVerification {
        fn_name: f.name.clone(),
        status: VerifyStatus::Unchecked,
        obligations_checked: 0,
        obligations_proven: 0,
        counterexample: None,
        note: Some("no requires/ensures contract declared".into()),
    }
}

/// Check a single function. Batch callers should use `verify_module` to share definitions.
pub fn verify_single_fn(m: &Module, fn_name: &str) -> Option<FnVerification> {
    let f = m.items.iter().rev().find_map(|item| match item {
        Item::Fn(f) if f.name == fn_name => Some(f),
        _ => None,
    })?;
    let mut result = [None];
    verify_pending(m, &[(0, f)], &mut result);
    result[0].take()
}

/// The definitions a proof can use.
struct Definitions {
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    fns: BTreeMap<String, FnDef>,
    refinements: BTreeMap<String, RefinementTypeDef>,
    types: DeclaredTypes,
    methods: BTreeMap<(String, String), Vec<FnDef>>,
    method_effects: MethodTable,
    call_graph: CallGraph,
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
    fn new(m: &Module) -> Self {
        let mut defs = Self {
            structs: BTreeMap::new(),
            tables: BTreeMap::new(),
            typestates: BTreeMap::new(),
            fns: BTreeMap::new(),
            refinements: BTreeMap::new(),
            types: DeclaredTypes::of(m),
            methods: BTreeMap::new(),
            method_effects: BTreeMap::new(),
            call_graph: CallGraph::build(m),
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
                        let effects = defs.method_effects.entry(key.clone()).or_default();
                        effects.include(f);
                        defs.methods.entry(key).or_default().push(f.clone());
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
}

fn verify_fn(
    f: &FnDef,
    defs: &Definitions,
    export: Option<&mut Vec<proof::Query>>,
) -> FnVerification {
    let Definitions {
        structs,
        tables,
        typestates,
        fns,
        refinements,
        types,
        methods,
        method_effects,
        call_graph,
        drop_writers,
    } = defs;
    let mut builder = SmtBuilder {
        structs,
        tables,
        typestates,
        fns,
        methods,
        refinements,
        types,
        effects: EffectScan {
            fns,
            tables,
            methods: method_effects,
            types,
        },
        call_graph,
        drop_writers,
        symbols: Symbols {
            floats: export.is_none() && fp::supports(f),
            ..Symbols::default()
        },
        initial_columns: Columns::new(),
        inline_depth: 0,
        expanding_enums: BTreeSet::new(),
        conditions_of: Vec::new(),
        obligations: Vec::new(),
        unsupported_reason: None,
        cur_fn_name: f.name.clone(),
        cur_fn_ret_ty: f.ret_ty.clone(),
        cur_fn_decreases: f.decreases.clone(),
        entry_decreases_smt: None,
        mode: Mode::Runs,
    };

    let mut init_state = SymState::default();
    for table in tables.values() {
        for field in &table.fields {
            builder.havoc_column(&table.name, &field.name, "", &mut init_state);
        }
    }
    builder.initial_columns = init_state.tables.clone();
    let mut check_entry = !f.requires.is_empty();
    let mut knows_entry = true;

    for p in &f.params {
        if p.mode == ParamMode::Take {
            // On `None` the reason is in `unsupported_reason`.
            let _ = builder.own(&p.ty);
        }
        let mut assump = Vec::new();
        let mut insp = Vec::new();
        let v = builder.make_param_val(&p.name, &p.name, &p.ty, &mut assump, &mut insp);
        init_state.assumptions.extend(assump);
        init_state.inspect_exprs.extend(insp);
        let given = init_state.assumptions.len();
        knows_entry &= builder.assume_at_entry(&mut init_state, |builder, state| {
            builder.refine(Some(&f.name), &p.name, &v, &p.ty, state)
        });
        check_entry |= init_state.assumptions.len() > given;
        init_state.vars.insert(p.name.clone(), v);
        init_state.declared.insert(p.name.clone(), p.ty.clone());
    }

    // Encode `requires` as assumptions
    let req_snap = init_state.clone();
    for req in &f.requires {
        knows_entry &= builder.assume_at_entry(&mut init_state, |builder, state| {
            let holds = builder.eval_scalar(req, state, &req_snap)?;
            state.assume(holds);
            Some(())
        });
    }

    let stopped = |status, reason| FnVerification {
        fn_name: f.name.clone(),
        status,
        obligations_checked: 0,
        obligations_proven: 0,
        counterexample: None,
        note: Some(reason),
    };
    let fallback = |reason| stopped(VerifyStatus::FallbackSim, reason);
    if let Some(reason) = builder.unsupported_reason {
        return fallback(reason);
    }
    // Do this before the body, even for a requires-only function. A witness
    // allows verification to continue but is not a proof of any obligation.
    // Evidence generation keeps the independent entry check and the full query list.
    let integer_fast_path = export.is_none() && !builder.symbols.floats;
    if check_entry
        && !(integer_fast_path && octagon::entry_sat(&builder.symbols, &init_state.assumptions))
    {
        if let Err((status, reason)) =
            check_preconditions(&builder.symbols, &init_state.assumptions, integer_fast_path)
        {
            return stopped(status, reason);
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
            if let Some(holds) = builder.eval_scalar(ens, &mut post_state, &initial_snapshot) {
                builder.prove(
                    format!("ensures[{idx}]: {}", fmt::format_expr(ens)),
                    "postcondition_violated".into(),
                    holds,
                    vec![
                        "update function implementation so the ensures postcondition holds on all paths".into(),
                        "or strengthen `requires { ... }` preconditions if edge inputs are disallowed".into(),
                    ],
                    &post_state,
                );
            }
        }
        // On `None` the reason is in `unsupported_reason`.
        if let Some(result) = &return_val {
            let _ = builder.refine(Some(&f.name), "result", result, &f.ret_ty, &mut post_state);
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
    if let Some(queries) = export {
        queries.extend(builder.obligations.iter().map(|ob| proof::Query {
            clause: ob.clause_label.clone(),
            problem: z3::proof_problem(&builder.symbols, ob),
        }));
    }
    let mut proven = 0usize;
    let mut first_fallback: Option<String> = None;
    let mut outcomes = Vec::with_capacity(total);
    let mut pending = Vec::new();
    for ob in &builder.obligations {
        let result = if !integer_fast_path {
            None
        } else if octagon::proves(&builder.symbols, ob) {
            Some(Z3Outcome::Unsat)
        } else {
            bv::check(&builder.symbols, ob)
        };
        if result.is_none() {
            pending.push(ob);
        }
        outcomes.push(result);
    }
    if let Some(statuses) = z3::batch_precheck_obligations(&builder.symbols, &pending) {
        for (slot, status) in outcomes.iter_mut().filter(|r| r.is_none()).zip(statuses) {
            if status == "unsat" {
                *slot = Some(Z3Outcome::Unsat);
            }
        }
    }

    for (ob, result) in builder.obligations.iter().zip(outcomes) {
        let outcome = result.unwrap_or_else(|| check_obligation_with_z3(&builder.symbols, ob));
        match outcome {
            Z3Outcome::Unsat => {
                proven += 1;
            }
            Z3Outcome::Sat(_) if !knows_entry => {
                first_fallback.get_or_insert_with(|| {
                    format!(
                        "PRECONDITION_UNKNOWN: `{}` is not proven without a requires clause or a \
                         refinement of a parameter that a proof does not follow; falling back to \
                         Tier 2 simulation",
                        ob.clause_label
                    )
                });
            }
            Z3Outcome::Sat(_) if builder.symbols.depends_on_untracked(ob) => {
                first_fallback.get_or_insert_with(|| {
                    format!(
                        "`{}` depends on a value that a proof does not follow, such as the result \
                         of a method or an element of a container; falling back to Tier 2 simulation",
                        ob.clause_label
                    )
                });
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
                first_fallback.get_or_insert_with(|| {
                    format!(
                        "SMT solver returned unknown ({}); falling back to Tier 2 simulation",
                        reason
                    )
                });
            }
        }
    }

    if let Some(note) = first_fallback {
        return FnVerification {
            fn_name: f.name.clone(),
            status: VerifyStatus::FallbackSim,
            obligations_checked: total,
            obligations_proven: proven,
            counterexample: None,
            note: Some(note),
        };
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
