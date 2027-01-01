mod builtin_faults;
mod bv;
mod containers;
mod drops;
mod eval;
mod fp;
pub(crate) mod index;
mod occurrences;
mod octagon;
pub(crate) mod proof;
mod quantifiers;
mod stmt;
mod symbols;
#[cfg(test)]
mod syntax_coverage;
mod tables;
mod variants;
mod z3;

pub(crate) use drops::{
    is_generated, original_expr, with_own_drop, with_source_names, write_drops,
};
use eval::*;
use index::ObligationIndex;
use symbols::*;
use z3::*;

use crate::ast::*;
use crate::fmt;
use crate::frontend::fn_key::visit_strings;
use crate::opt::generic_fns::{OnUnknownType, monomorphize_generic_fns, source_callee};
use crate::opt::generic_types::subst_fn_types;
use crate::verify::builtins;
use crate::verify::effects::{
    CallGraph, EffectScan, Effects, MethodTable, ROWS, for_each_place, method_table, root_var,
};
use crate::verify::expr_ty::{DeclaredTypes, VarTy, base_name, container_method_ty};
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

impl FnVerification {
    /// `drops::write_drops` gives some variables new names, which the source does not have.
    fn use_source_names(&mut self) {
        let fix = |text: &mut String| *text = drops::with_source_names(text);
        self.note.iter_mut().for_each(fix);
        if let Some(ce) = &mut self.counterexample {
            fix(&mut ce.violated_clause);
            fix(&mut ce.fault);
            ce.suggested_constraints.iter_mut().for_each(fix);
        }
    }
}

/// Zero-based within a loop. The diagnostic does not identify which loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InvariantFailure {
    Entry(usize),
    Step(usize),
}

impl InvariantFailure {
    fn diagnostic(self, expr: &str) -> (String, &'static str) {
        match self {
            Self::Entry(i) => (
                format!("loop invariant base[{i}]: {expr}"),
                "loop_invariant_entry_violated",
            ),
            Self::Step(i) => (
                format!("loop invariant step[{i}]: {expr}"),
                "loop_invariant_not_preserved",
            ),
        }
    }
}

pub(crate) fn invariant_failure(v: &FnVerification) -> Option<InvariantFailure> {
    if v.status != VerifyStatus::ProofFailed {
        return None;
    }
    let ce = v.counterexample.as_ref()?;
    let (_, rest) = ce.violated_clause.split_once('[')?;
    let (index, expr) = rest.split_once("]: ")?;
    let i = index.parse::<usize>().ok()?;
    if expr.is_empty() || expr.trim() != expr {
        return None;
    }
    // Round-trip the complete label to reject embedded labels and noncanonical indices.
    [InvariantFailure::Entry(i), InvariantFailure::Step(i)]
        .into_iter()
        .find(|failure| {
            let (label, fault) = failure.diagnostic(expr);
            ce.fault == fault && ce.violated_clause == label
        })
}

/// `m` with stdlib types linked and every generic struct and enum replaced by its instances.
/// A proof needs the declared type of each field.
pub(crate) fn with_concrete_types(m: &Module) -> Cow<'_, Module> {
    concrete_from_linked(crate::stdlib::with_referenced_stdlib(m)).0
}

/// Keep the original bodies alongside the proof input, outside the AST and its cache keys.
pub(crate) fn concrete_from_linked(
    mut concrete: Cow<'_, Module>,
) -> (Cow<'_, Module>, BTreeMap<String, Block>) {
    let is_extern = |item: &Item| matches!(item, Item::ExternFn(_));
    if concrete.items.iter().any(is_extern) {
        crate::opt::c_abi::resolve_c_signatures(concrete.to_mut());
    }
    if let Some(with_places) = crate::opt::contracts::with_places_for_proof(&concrete) {
        concrete = Cow::Owned(with_places);
    }
    rename_hiding_type_params(&mut concrete);
    // What a generic function drops depends on its types, too.
    let mut sources = BTreeMap::new();
    if drops::has_drops(&concrete) {
        crate::opt::mono::lower_with_drops(
            concrete.to_mut(),
            crate::opt::mono::Target::Proof {
                sources: &mut sources,
            },
        );
    } else if crate::opt::generic_types::has_generic_adts(&concrete) {
        let open_impls = specialize_for_proof(concrete.to_mut());
        concrete.to_mut().items.extend(open_impls);
    }
    let methods = methods_as_functions(&concrete);
    if !methods.is_empty() {
        concrete.to_mut().items.extend(methods);
    }
    (concrete, sources)
}

pub(crate) fn specialize_for_proof(m: &mut Module) -> Vec<Item> {
    let mut templates: Vec<_> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) if !f.type_params.is_empty() => Some(f.clone()),
            _ => None,
        })
        .collect();
    let calls = (templates.len() > 1).then(|| CallGraph::build(m));
    monomorphize_generic_fns(m, OnUnknownType::KeepCall);

    // Type specialization discards open impls. Keep bound candidates in the proof
    // index and cache key. Without a concrete body, prove_impls must decline.
    let bounds: BTreeSet<_> = templates
        .iter()
        .flat_map(|f| &f.type_bounds)
        .map(|(_, name)| name)
        .collect();
    let open_impls = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Impl(i) if !i.type_params.is_empty() && bounds.contains(&i.trait_name) => {
                Some(item.clone())
            }
            _ => None,
        })
        .collect();

    // A concrete proof covers the drops of that instance. Only the template checks a
    // bounded method against every implementation, including ones no caller selects.
    // Without any instance, the template is the sole proof target.
    let copies: BTreeSet<_> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some(source_callee(&f.name)),
            _ => None,
        })
        .collect();
    let roots: BTreeSet<_> = templates
        .iter()
        // A program cannot call the function for a library method, only its copies.
        .filter(|f| f.origin_module.as_deref() != Some("<stdlib>/std_result"))
        .filter(|f| !f.type_bounds.is_empty() || !copies.contains(f.name.as_str()))
        .map(|f| f.name.clone())
        .collect();
    // Calls in a template still use source names, even when a concrete caller also
    // produced a specialized copy of the same helper.
    templates.retain(|f| {
        roots.contains(&f.name)
            || calls
                .as_ref()
                .is_some_and(|graph| roots.iter().any(|root| graph.fn_can_reach(root, &f.name)))
    });
    crate::opt::generic_types::monomorphize_including(m, &mut [], &mut templates);
    m.items.extend(templates.into_iter().map(Item::Fn));
    open_impls
}

/// A method is proven like a function with the name `Type.method`, which no function can have.
fn methods_as_functions(m: &Module) -> Vec<Item> {
    let mut functions = Vec::new();
    for item in &m.items {
        let Item::Impl(i) = item else { continue };
        for f in &i.methods {
            if i.type_params.is_empty() && f.type_params.is_empty() {
                let name = format!("{}.{}", i.target_ty, f.name);
                functions.push(Item::Fn(FnDef { name, ..f.clone() }));
            }
        }
    }
    functions
}

/// In `fn f<T>` the name `T` is the parameter, also where a type, an effect or a built-in module has
/// the name `T`. Gives such a parameter a name that nothing else can have, so that a name has one
/// meaning in a proof.
fn rename_hiding_type_params(m: &mut Cow<'_, Module>) {
    let mut declared: BTreeSet<String> = m.items.iter().filter_map(owner_name).cloned().collect();
    declared.extend(builtins::OPS.iter().map(|op| op.owner.to_string()));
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
                let bounds = f.type_bounds.iter_mut().filter(|(of, _)| of == param);
                bounds.for_each(|(of, _)| of.clone_from(&own));
                names.insert(param.clone(), TypeExpr::Named(own.clone()));
                *param = own;
            }
            subst_fn_types(f, &names);
        }
    }
}

/// The name of an item that can stand before the `.` of a call.
fn owner_name(item: &Item) -> Option<&String> {
    match item {
        Item::Effect(e) => Some(&e.name),
        Item::Struct(s) => Some(&s.name),
        Item::Table(t) => Some(&t.name),
        Item::Typestate(t) => Some(&t.name),
        Item::TypeAlias(t) => Some(&t.name),
        _ => None,
    }
}

pub fn verify_module(m: &Module) -> Vec<FnVerification> {
    verify_linked(crate::stdlib::with_referenced_stdlib(m))
}

pub(crate) fn verify_linked(linked: Cow<'_, Module>) -> Vec<FnVerification> {
    let (concrete, sources) = concrete_from_linked(linked);
    let m = &*concrete;
    let functions: Vec<_> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if !is_generated(f) => Some(f),
            _ => None,
        })
        .enumerate()
        .collect();
    let mut results = vec![None; functions.len()];
    verify_pending(m, sources, &functions, &mut results);
    results
        .into_iter()
        .map(|v| v.expect("missing verification result"))
        .collect()
}

/// The names of the functions that have something to prove. A type anywhere in the module can
/// add one, also if the function does not use it.
pub(super) fn functions_to_prove(m: &Module) -> Vec<&str> {
    let index = ObligationIndex::new(m);
    let functions = m.items.iter().filter_map(|it| match it {
        Item::Fn(f) if !is_generated(f) && index.needs_prover(f) => Some(f.name.as_str()),
        _ => None,
    });
    functions.collect()
}

/// Only build the solver's definitions and reserve worker stacks for functions
/// that need a proof. The caller supplies the source order, including cache hits.
pub(super) fn verify_pending(
    m: &Module,
    sources: BTreeMap<String, Block>,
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
    let mut defs = Definitions::new(m);
    defs.sources = sources;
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
            for (idx, mut v) in h.join().expect("verification worker failed") {
                if !defs.dropped.is_empty() {
                    v.use_source_names();
                }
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
    verify_pending(m, BTreeMap::new(), &[(0, f)], &mut result);
    result[0].take()
}

/// The definitions a proof can use.
struct Definitions {
    sources: BTreeMap<String, Block>,
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    fns: BTreeMap<String, FnDef>,
    refinements: BTreeMap<String, RefinementTypeDef>,
    types: DeclaredTypes,
    /// The parameters of the methods and the operations, by the type without its arguments or the
    /// effect, and the name.
    methods: BTreeMap<(String, String), Vec<Vec<Param>>>,
    method_effects: MethodTable,
    call_graph: CallGraph,
    /// The functions with the bodies of a method, by the trait and its name.
    impls: BTreeMap<(String, String), Vec<String>>,
    /// The types whose values run a `drop` that a proof has to follow.
    dropped: BTreeSet<String>,
}

impl Definitions {
    fn new(m: &Module) -> Self {
        let mut defs = Self {
            sources: BTreeMap::new(),
            structs: BTreeMap::new(),
            tables: BTreeMap::new(),
            typestates: BTreeMap::new(),
            fns: BTreeMap::new(),
            refinements: BTreeMap::new(),
            types: DeclaredTypes::of(m),
            methods: BTreeMap::new(),
            method_effects: method_table(m),
            call_graph: CallGraph::build(m),
            impls: BTreeMap::new(),
            dropped: drops::dropped_types(m),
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
                        defs.methods.entry(key).or_default().push(f.params.clone());
                        let bodies = defs.impls.entry((i.trait_name.clone(), f.name.clone()));
                        let body = format!("{}.{}", i.target_ty, f.name);
                        bodies.or_default().push(body);
                    }
                }
                Item::Effect(e) => {
                    for op in &e.ops {
                        let key = (e.name.clone(), op.name.clone());
                        defs.methods.entry(key).or_default().push(op.params.clone());
                    }
                }
                Item::ExternFn(_) | Item::Test(_) | Item::Trait(_) => {}
            }
        }
        defs
    }
}

fn verify_fn(
    f: &FnDef,
    defs: &Definitions,
    export: Option<&mut Vec<proof::Query>>,
) -> FnVerification {
    let Definitions {
        sources,
        structs,
        tables,
        typestates,
        fns,
        refinements,
        types,
        methods,
        method_effects,
        call_graph,
        impls,
        dropped,
    } = defs;
    // Nothing writes the drops of a generic function, which depend on its types.
    let mut unwritten_drops = BTreeSet::new();
    if !dropped.is_empty() && !f.type_params.is_empty() {
        unwritten_drops.extend(dropped.iter().chain(&f.type_params).cloned());
    }
    let mut builder = SmtBuilder {
        sources,
        source: sources.get(&f.name),
        model_labels: BTreeMap::new(),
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
        impls,
        bounds: &f.type_bounds,
        dropped,
        unwritten_drops,
        symbols: Symbols {
            floats: export.is_none() && fp::supports(f),
            ..Symbols::default()
        },
        initial_columns: Columns::new(),
        inline_depth: 0,
        expanding_enums: BTreeSet::new(),
        conditions_of: Vec::new(),
        refined_fields: 0,
        knows_fields: true,
        obligations: Vec::new(),
        unsupported_reason: None,
        cur_fn_name: f.name.clone(),
        cur_fn_ret_ty: f.ret_ty.clone(),
        cur_fn_decreases: f.decreases.clone(),
        entry_decreases_smt: None,
        mode: Mode::Runs,
        in_clause: false,
    };

    let mut init_state = SymState::default();
    builder.havoc_tables("", &mut init_state);
    builder.initial_columns = init_state.tables.clone();
    let mut check_entry = !f.requires.is_empty();
    let mut knows_entry = true;
    let mut left_out = Vec::new();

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
        knows_entry &= builder.assume_at_entry(&mut init_state, &mut left_out, |builder, state| {
            builder.refine(Some(&f.name), &p.name, &v, &p.ty, state)
        });
        check_entry |= init_state.assumptions.len() > given;
        init_state.vars.insert(p.name.clone(), v);
        init_state.declared.insert(p.name.clone(), p.ty.clone());
    }

    check_entry |= builder.refined_fields > 0;

    // Encode `requires` as assumptions
    let req_snap = init_state.clone();
    for req in &f.requires {
        let known = builder.assume_at_entry(&mut init_state, &mut left_out, |builder, state| {
            let holds = builder.eval_scalar(req, state, &req_snap)?;
            state.assume(holds);
            Some(())
        });
        // Dropping a quantified premise would hide an impossible input domain.
        if !known && quantifiers::has_range_query(req) {
            builder.unsupported_reason = Some("unsupported quantified precondition".into());
        }
        knows_entry &= known;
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
    check_entry |= !left_out.is_empty();
    let entry = [&init_state.assumptions[..], &left_out].concat();
    if check_entry
        && !(integer_fast_path && octagon::entry_sat(&builder.symbols, &entry))
        && let Err((status, reason)) =
            check_preconditions(&builder.symbols, &entry, integer_fast_path)
    {
        return stopped(status, reason);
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
        if let (Some(bind), Some(rv)) = (&f.ensures_bind, &return_val) {
            post_state.vars.insert(bind.clone(), rv.clone());
        }
        for (idx, ens) in f.ensures.iter().enumerate() {
            let holds = builder
                .as_clause(|builder| builder.eval_scalar(ens, &mut post_state, &initial_snapshot));
            if let Some(holds) = holds {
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
        let abstract_model =
            matches!(outcome, Z3Outcome::Sat(_)) && builder.symbols.depends_on_untracked(ob);
        let exact = if abstract_model
            && knows_entry
            && builder.knows_fields
            && ob.fault_kind == "postcondition_violated"
        {
            builder.symbols.empty_prefix_witness(ob)
        } else {
            None
        };
        let unresolved = abstract_model && exact.is_none();
        match exact.unwrap_or(outcome) {
            Z3Outcome::Unsat => {
                proven += 1;
            }
            Z3Outcome::Sat(_) if !(knows_entry && builder.knows_fields) => {
                first_fallback.get_or_insert_with(|| {
                    format!(
                        "PRECONDITION_UNKNOWN: `{}` is not proven without a requires clause or a \
                         refinement of a parameter or a field that a proof does not follow; \
                         falling back to Tier 2 simulation",
                        ob.clause_label
                    )
                });
            }
            Z3Outcome::Sat(_) if unresolved => {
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
                        values: if dropped.is_empty() {
                            model
                        } else {
                            drops::source_values(model, &builder.model_labels)
                        },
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

#[cfg(test)]
mod invariant_failure_tests {
    use super::*;

    fn verify(invariants: &str) -> FnVerification {
        let source = format!(
            "module test_loop
             fn f() -> u64 {{
                 let mut i: u64 = 0;
                 while i < 3 invariant {{ {invariants} }} {{ i += 1; }}
                 i
             }}"
        );
        verify_single_fn(&crate::parser::parse_module(&source).unwrap(), "f").unwrap()
    }

    #[test]
    fn identifies_induction_phase_and_zero_based_index() {
        for (invariants, expected, prefix, fault) in [
            (
                "i > 0",
                InvariantFailure::Entry(0),
                "loop invariant base[0]: ",
                "loop_invariant_entry_violated",
            ),
            (
                "i <= 3, i <= 2",
                InvariantFailure::Step(1),
                "loop invariant step[1]: ",
                "loop_invariant_not_preserved",
            ),
        ] {
            let v = verify(invariants);
            assert_eq!(invariant_failure(&v), Some(expected), "{v:?}");
            let ce = v.counterexample.unwrap();
            assert!(ce.violated_clause.starts_with(prefix));
            assert_eq!(ce.fault, fault);
        }
    }

    #[test]
    fn rejects_ambiguous_or_incomplete_evidence() {
        let mut v = verify("i <= 2");
        assert_eq!(invariant_failure(&v), Some(InvariantFailure::Step(0)));
        for status in [
            VerifyStatus::Proven,
            VerifyStatus::Unchecked,
            VerifyStatus::FallbackSim,
        ] {
            v.status = status;
            assert_eq!(invariant_failure(&v), None);
        }
        v.status = VerifyStatus::ProofFailed;
        let ce = v.counterexample.take().unwrap();
        assert_eq!(invariant_failure(&v), None);
        for fault in [
            "loop_invariant_entry_violated",
            "loop_termination_not_decreasing",
        ] {
            v.counterexample = Some(Counterexample {
                fault: fault.into(),
                ..ce.clone()
            });
            assert_eq!(invariant_failure(&v), None);
        }
        for label in [
            "loop invariant base[0]: false",
            "ensures[0]: loop invariant step[0]: false",
            "other loop invariant step[0]: false",
            "loop invariant step[+1]: false",
            "loop invariant step[01]: false",
            "loop invariant step[18446744073709551616]: false",
            "loop invariant step[1x]: false",
            "loop invariant step[1]:false",
            "loop invariant step[1]: ",
        ] {
            v.counterexample = Some(Counterexample {
                violated_clause: label.into(),
                ..ce.clone()
            });
            assert_eq!(invariant_failure(&v), None, "{label}");
        }
    }
}
