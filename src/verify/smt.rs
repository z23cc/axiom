mod eval;
mod stmt;
mod symbols;
mod z3;

use eval::*;
use symbols::*;
use z3::*;

use crate::ast::*;
use crate::fmt;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::verify::effects::{CallGraph, EffectScan, Effects, MethodTable};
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

/// `m` with stdlib types linked and every generic struct and enum replaced by its instances.
/// A proof needs the declared type of each field.
pub(crate) fn with_concrete_types(m: &Module) -> Cow<'_, Module> {
    let mut concrete = m.clone();
    let orig_len = concrete.items.len();
    crate::stdlib::link_referenced_stdlib(&mut concrete);
    let linked_stdlib = concrete.items.len() != orig_len;
    let has_generics = crate::opt::generic_types::has_generic_adts(&concrete);
    if !linked_stdlib && !has_generics {
        return Cow::Borrowed(m);
    }
    if has_generics {
        monomorphize_generic_fns(&mut concrete, OnUnknownType::KeepCall);
        crate::opt::generic_types::monomorphize_generic_types(&mut concrete);
    }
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

pub(crate) fn fn_has_smt_obligations(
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
    let is_ref = |ty: &TypeExpr| {
        matches!(
            ty,
            TypeExpr::Named(n)
                if refinements
                    .get(n)
                    .is_some_and(|td| !matches!(td.predicate, Expr::BoolLit(true, _)))
        )
    };
    if is_ref(&f.ret_ty) || f.params.iter().any(|p| is_ref(&p.ty)) {
        return true;
    }
    fn block_uses_refinement(
        blk: &Block,
        refinements: &BTreeMap<String, RefinementTypeDef>,
        fns: &BTreeMap<String, FnDef>,
    ) -> bool {
        let is_ref = |ty: &TypeExpr| {
            matches!(
                ty,
                TypeExpr::Named(n)
                    if refinements
                        .get(n)
                        .is_some_and(|td| !matches!(td.predicate, Expr::BoolLit(true, _)))
            )
        };
        fn expr_calls_refined(
            e: &Expr,
            refinements: &BTreeMap<String, RefinementTypeDef>,
            fns: &BTreeMap<String, FnDef>,
        ) -> bool {
            match e {
                Expr::Call { callee, args, .. } => {
                    if let Some(cf) = fns.get(callee) {
                        if cf.params.iter().any(|p| {
                            matches!(
                                &p.ty,
                                TypeExpr::Named(n)
                                    if refinements.get(n).is_some_and(|td| {
                                        !matches!(td.predicate, Expr::BoolLit(true, _))
                                    })
                            )
                        }) {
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
    pub(crate) fn new(m: &Module) -> Self {
        let mut defs = Self {
            structs: BTreeMap::new(),
            tables: BTreeMap::new(),
            typestates: BTreeMap::new(),
            fns: BTreeMap::new(),
            refinements: BTreeMap::new(),
            types: DeclaredTypes::of(m),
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
        call_graph,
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
        call_graph,
        drop_writers,
        symbols: Symbols::default(),
        fresh_counter: 0,
        inline_depth: 0,
        conditions_of: Vec::new(),
        obligations: Vec::new(),
        unsupported_reason: None,
        cur_fn_name: f.name.clone(),
        cur_fn_ret_ty: f.ret_ty.clone(),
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
    let mut first_fallback: Option<String> = None;
    let batch_statuses = z3::batch_precheck_obligations(&builder.symbols, &builder.obligations);

    for (idx, ob) in builder.obligations.iter().enumerate() {
        let outcome = if batch_statuses
            .as_ref()
            .and_then(|bs| bs.get(idx))
            .is_some_and(|s| s == "unsat")
        {
            Z3Outcome::Unsat
        } else {
            check_obligation_with_z3(&builder.symbols, ob)
        };
        match outcome {
            Z3Outcome::Unsat => {
                proven += 1;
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
