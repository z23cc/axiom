mod arenas;
mod comparisons;
mod concurrency;
mod conditions;
mod contracts;
mod effects;
mod elements;
mod expressions;
mod impls;
mod jumps;
mod layout;
mod lending;
mod loans;
mod maps;
mod match_coverage;
mod names;
mod ownership;
mod patterns;
mod performed;
mod pipelines;
mod purity;
mod races;
mod scalar;
mod signatures;
mod single;
mod statements;
mod written;

pub use elements::simple_vec_resource;
pub(crate) use names::BUILT_IN;

pub use arenas::{CallbackCapture, CaptureReport, FunctionCaptures, NamedCallback, capture_report};

use crate::ast::*;
use crate::fmt;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::generic_fns::{EndlessCall, GenericFns, OnUnknownType, monomorphize_generic_fns};
use crate::opt::generic_growth::{EndlessGrowth, endless_growth};
use crate::opt::generic_types::{
    alias_cycles, subst_type_expr, unify_type_params, with_labels_in_view, written_types,
};
use crate::stdlib::HIDDEN_LIBRARY_ENUM;
use crate::verify::effects::CallGraph;
use crate::verify::{
    builtins,
    expr_ty::{DeclaredTypes, base_name, closure_sig},
    habits,
};
pub(crate) use arenas::unsafe_arenas;
use effects::{ClosureFacts, ClosureFrame, ClosureRun, Handled, PolyEffects, RunKey};
use jumps::Body;
use loans::{Does, Gets, Held, Loans};
use ownership::{Goes, Operand, Owner};
use patterns::Matched;
use races::How;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::rc::Rc;

/// Machine-executable auto-patch emitted directly by the Tier 0 compiler alongside a diagnostic.
/// Allows AI coding agents (or `apply_diagnostic_patches`) to fix ownership, mutability,
/// and effect errors in 1 deterministic round with 0 guesswork.
#[derive(Debug, Clone)]
pub struct AutoPatch {
    pub op: String, // "replace_in_line" | "replace_in_fn" | "replace_in_fn_sig" | "insert_effect" | "add_impl_stub"
    pub fn_name: String,
    pub line: usize,
    pub find: String,
    pub replace: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String, // "ERROR" | "WARNING"
    pub symbol: String,
    pub line: usize,
    pub col: usize,
    pub message: String,
    pub suggestions: Vec<String>,
    pub quick_fix: Option<crate::parser::QuickFix>,
    pub auto_patches: Vec<AutoPatch>,
}

#[derive(Debug, Clone)]
pub struct TypedHoleInfo {
    pub id: String,
    pub fn_name: String,
    pub line: usize,
    pub col: usize,
    pub expected_type: String,
    pub available_effects: Vec<String>,
    pub in_scope: Vec<(String, String, String)>, // (name, mode, type)
    pub ensures_clauses: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    pub holes: Vec<TypedHoleInfo>,
    /// The types of the module have no end, so no function was checked and `holes` is empty.
    pub stopped: bool,
}

impl CheckResult {
    fn stopped(diagnostics: Vec<Diagnostic>) -> Self {
        CheckResult {
            diagnostics,
            holes: Vec::new(),
            stopped: true,
        }
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity == "ERROR")
    }
}

#[derive(Debug, Clone)]
struct VarInfo {
    binding_id: usize,
    ty: TypeExpr,
    /// Whether `ty` can be wrong: it comes from a parameter or the result of a closure in a
    /// variable, which are `u64` here whatever the calls pass.
    guessed: bool,
    /// Whether nobody wrote the type of the elements that it has. See `written`.
    unwritten_elems: bool,
    match_bounds: Option<(i128, i128)>,
    mutable: bool,
    linear: bool,
    owned: bool,
    moved: bool,
    moved_line: Option<usize>,
}

/// What a closure runs, and the variables that it uses from around it.
struct ClosureCode {
    params: Vec<String>,
    body: Expr,
    env: BTreeMap<String, VarInfo>,
    in_contract: bool,
}

pub fn check_module(m: &Module) -> CheckResult {
    check_and_link(m).0
}

/// Keep the pre-specialization module for the prover, which uses its own
/// unknown-type policy when instantiating generic calls.
pub fn check_and_link(m: &Module) -> (CheckResult, Cow<'_, Module>) {
    check_edit(m, None)
}

/// Only a successfully checked session graph may be supplied as the predecessor.
pub(crate) fn check_edit<'a>(
    m: &'a Module,
    previous: Option<&Module>,
) -> (CheckResult, Cow<'a, Module>) {
    let mut shadows = patterns::shadowed_bindings(m);
    shadows.extend(single::values(m));
    shadows.extend(layout::narrow_fields(m));
    let (linked, shorthand) = crate::stdlib::linked_with_diagnostics(m);
    if let [hidden, ..] = &shorthand[..]
        && hidden.code == HIDDEN_LIBRARY_ENUM
    {
        // The errors in the library would follow from it.
        let mut res = check_module_linked(m, None);
        res.diagnostics = shorthand;
        return (res, linked);
    }
    let unknown_types = signatures::check(&linked);
    let previous =
        previous.filter(|old| matches!(linked, Cow::Borrowed(_)) && scalar::compatible(old, m));
    let mut res = check_module_linked(&linked, previous);
    let is_hidden = |d: &Diagnostic| d.code == HIDDEN_LIBRARY_ENUM;
    if res.diagnostics.iter().any(is_hidden) {
        let own = m.items.iter().find_map(|item| match item {
            Item::Typestate(ts) if ts.name == "Option" => Some(ts),
            _ => None,
        });
        let hides = |_: &&TypestateDef| !crate::stdlib::replaces_library_enum(m, "Option");
        if let Some(own) = own.filter(hides) {
            // The other errors can follow from it.
            res.diagnostics = vec![crate::stdlib::hides_library_enum(own)];
            return (res, linked);
        }
        // Nothing hides it: an error before the call left the type of the elements unknown.
        let others = (res.diagnostics.iter()).any(|d| d.severity == "ERROR" && !is_hidden(d));
        if others {
            // A method of what the call gives is at the same place.
            let hidden = res.diagnostics.iter().filter(|d| is_hidden(d));
            let places: BTreeSet<_> = hidden.map(|d| (d.line, d.col)).collect();
            let follows =
                |d: &Diagnostic| d.code == "UNKNOWN_METHOD" && places.contains(&(d.line, d.col));
            res.diagnostics.retain(|d| !is_hidden(d) && !follows(d));
        }
        for d in res.diagnostics.iter_mut().filter(|d| is_hidden(d)) {
            d.code = "CANNOT_INFER_TYPE".into();
            d.message = "the type of the elements is not known at this point".into();
            d.suggestions = vec!["give the list a type: `let items: Vec<u64> = ...`".into()];
        }
    }
    res.diagnostics.splice(0..0, unknown_types);
    // A wrong shorthand goes on as a value of some type, so an error at the same place repeats it.
    let place = |d: &Diagnostic| (d.line, d.col, d.symbol.clone());
    let wrong: BTreeSet<_> = shorthand.iter().map(place).collect();
    let is_repeated =
        |d: &Diagnostic| d.code.ends_with("TYPE_MISMATCH") && wrong.contains(&place(d));
    res.diagnostics.retain(|d| !is_repeated(d));
    res.diagnostics.splice(0..0, shorthand);
    res.diagnostics.splice(0..0, shadows);
    check_effect_names(&linked, &mut res.diagnostics);
    // Not in `linked`: a program can have its own `Option`. First, because more errors follow from
    // the wrong one of the two.
    res.diagnostics.splice(0..0, names::duplicate_names(m));
    if !m.pure_modules.is_empty() {
        purity::check_declarations(m, &mut res.diagnostics);
    }
    res.diagnostics
        .extend(crate::opt::contracts::changed_elements(&linked));
    res.diagnostics.extend(impls::duplicate_impls(&linked));
    res.diagnostics.extend(conditions::circular_conditions(m));
    (res, linked)
}

fn check_effect_names(m: &Module, diagnostics: &mut Vec<Diagnostic>) {
    let valid = builtins::all_effects(m);
    fn signature(
        name: &str,
        span: Span,
        uses: &[String],
        params: &[TypeExpr],
        valid: &BTreeSet<String>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for effect in uses.iter().filter(|e| !valid.contains(*e)) {
            diagnostics.push(Diagnostic {
                code: "UNKNOWN_EFFECT".into(),
                severity: "ERROR".into(),
                symbol: name.into(),
                line: span.line,
                col: span.col,
                message: format!("unknown effect '{effect}' in uses of '{name}'"),
                suggestions: habits::effect(effect).map(Into::into).into_iter().collect(),
                quick_fix: None,
                auto_patches: vec![],
            });
        }
        for ty in params {
            if let TypeExpr::Fn { params, uses, .. } = ty {
                signature(name, span, uses, params, valid, diagnostics);
            }
        }
    }
    let mut check =
        |name: &str, span: Span, uses: &[String], effect_params: &[String], params: &[Param]| {
            let local_valid: std::borrow::Cow<'_, BTreeSet<String>> = if effect_params.is_empty() {
                std::borrow::Cow::Borrowed(&valid)
            } else {
                let mut extended = valid.clone();
                extended.extend(effect_params.iter().cloned());
                std::borrow::Cow::Owned(extended)
            };
            signature(name, span, uses, &[], &local_valid, diagnostics);
            for p in params {
                if let TypeExpr::Fn { params, uses, .. } = &p.ty {
                    signature(name, p.span, uses, params, &local_valid, diagnostics);
                }
            }
        };
    for item in &m.items {
        match item {
            Item::Fn(f) => check(&f.name, f.span, &f.uses, &f.effect_params, &f.params),
            Item::ExternFn(f) => check(
                &f.name,
                f.span,
                f.uses.as_deref().unwrap_or_default(),
                &[],
                &f.params,
            ),
            Item::Impl(i) => {
                for f in &i.methods {
                    check(&f.name, f.span, &f.uses, &f.effect_params, &f.params);
                }
            }
            Item::Trait(t) => {
                for f in &t.methods {
                    check(&f.name, f.span, &f.uses, &[], &f.params);
                }
            }
            _ => {}
        }
    }
}

fn endless_generic_type(growth: &EndlessGrowth) -> Diagnostic {
    Diagnostic {
        code: "ENDLESS_GENERIC_TYPE".into(),
        severity: "ERROR".into(),
        symbol: growth.type_name.into(),
        line: growth.span.line,
        col: growth.span.col,
        message: format!(
            "{} of generic type '{}' needs a larger type every time: {} -> ...",
            growth.place, growth.type_name, growth.path
        ),
        suggestions: vec![
            "pass the type parameters on unchanged there, or name a concrete type".into(),
        ],
        quick_fix: None,
        auto_patches: Vec::new(),
    }
}

fn endless_generic_fn(call: &EndlessCall) -> Diagnostic {
    Diagnostic {
        code: "ENDLESS_GENERIC_FN".into(),
        severity: "ERROR".into(),
        symbol: call.caller.clone(),
        line: call.span.line,
        col: call.span.col,
        message: format!(
            "the call of '{}' in generic function '{}' needs a larger copy every time: {} -> ...",
            call.callee, call.caller, call.path
        ),
        suggestions: vec!["call it with values of the same types there".into()],
        quick_fix: None,
        auto_patches: Vec::new(),
    }
}

fn recursive_type_alias(cycle: &[&RefinementTypeDef]) -> Diagnostic {
    let first = cycle[0];
    let names: Vec<&str> = cycle.iter().map(|td| td.name.as_str()).collect();
    Diagnostic {
        code: "RECURSIVE_TYPE_ALIAS".into(),
        severity: "ERROR".into(),
        symbol: first.name.clone(),
        line: first.span.line,
        col: first.span.col,
        message: format!(
            "type alias '{}' is defined by itself: {} -> {}",
            first.name,
            names.join(" -> "),
            first.name
        ),
        suggestions: vec!["name a type that is not one of these aliases".into()],
        quick_fix: None,
        auto_patches: Vec::new(),
    }
}

fn check_module_linked(m: &Module, previous: Option<&Module>) -> CheckResult {
    // Every other check, and the prover after them, needs types that have an end. This runs again
    // on the copies, because an alias can have the name of one.
    let cycles = alias_cycles(m);
    let mut diagnostics: Vec<_> = cycles.iter().map(|c| recursive_type_alias(c)).collect();
    diagnostics.extend(endless_growth(m).iter().map(endless_generic_type));
    if !diagnostics.is_empty() {
        return CheckResult::stopped(diagnostics);
    }
    let labels = with_labels_in_view(m);
    let previous = previous.filter(|_| matches!(labels, Cow::Borrowed(_)));
    let m = &*labels;
    if crate::opt::generic_types::has_generic_adts(m) {
        let mut mono_mod = m.clone();
        let GenericFns {
            bounds: bound_obligations,
            endless,
            ..
        } = monomorphize_generic_fns(&mut mono_mod, OnUnknownType::AssumeU64);
        // No error in a module without generic types: the interpreter needs no copies there.
        if !endless.is_empty() {
            return CheckResult::stopped(endless.iter().map(endless_generic_fn).collect());
        }
        let mut bound_types: Vec<_> = bound_obligations
            .iter()
            .map(|ob| ob.concrete_ty.clone())
            .collect();
        crate::opt::generic_types::monomorphize_with(&mut mono_mod, &mut bound_types);
        let mut res = check_module_linked(&mono_mod, None);
        for diag in &mut res.diagnostics {
            let patches = diag.auto_patches.iter_mut();
            let texts = patches
                .flat_map(|patch| [&mut patch.find, &mut patch.replace, &mut patch.description])
                .chain(diag.quick_fix.iter_mut().map(|fix| &mut fix.replacement))
                .chain(&mut diag.suggestions)
                .chain([&mut diag.message]);
            texts.for_each(|text| *text = written_types(text));
        }
        for hole in &mut res.holes {
            let in_scope = hole.in_scope.iter_mut().map(|(_, _, ty)| ty);
            in_scope
                .chain([&mut hole.expected_type])
                .for_each(|ty| *ty = written_types(ty));
        }
        // Verify all trait-bound obligations recorded before monomorphization against concrete impls!
        let mut concrete_impls: BTreeSet<(String, String)> = BTreeSet::new();
        for it in &mono_mod.items {
            if let Item::Impl(im) = it
                && !im.trait_name.is_empty()
            {
                concrete_impls.insert((im.target_ty.clone(), im.trait_name.clone()));
            }
        }
        for (ob, ty) in bound_obligations.into_iter().zip(bound_types) {
            let raw_name = ob.concrete_ty.display();
            if !concrete_impls.contains(&(ty.display(), ob.required_trait.clone())) {
                res.diagnostics.push(Diagnostic {
                    code: "TRAIT_BOUND_NOT_SATISFIED".into(),
                    severity: "ERROR".into(),
                    symbol: ob.caller_fn.clone(),
                    line: ob.span.line,
                    col: ob.span.col,
                    message: format!(
                        "type '{}' does not satisfy trait bound `{}: {}` required by '{}'",
                        raw_name, ob.type_param, ob.required_trait, ob.callee_fn
                    ),
                    suggestions: vec![format!(
                        "add `impl {} for {} {{ ... }}`",
                        ob.required_trait, raw_name
                    )],
                    quick_fix: None,
                    auto_patches: vec![AutoPatch {
                        op: "add_impl_stub".into(),
                        fn_name: ob.caller_fn,
                        line: ob.span.line,
                        find: String::new(),
                        replace: format!(
                            "impl {} for {} {{\n    // implement required methods\n}}",
                            ob.required_trait, raw_name
                        ),
                        description: format!(
                            "add `impl {} for {}` implementation block",
                            ob.required_trait, raw_name
                        ),
                    }],
                });
            }
        }
        return res;
    }
    let (mut res, can_escape) = check_items(m, previous);
    // Whether a value is owned, or can be the key of a map, depends on its type. So a generic
    // function can break a rule that only its copies show.
    let is_generic = |it: &Item| matches!(it, Item::Fn(f) if !f.type_params.is_empty());
    let mut copies = Cow::Borrowed(m);
    if m.items.iter().any(is_generic)
        && monomorphize_generic_fns(copies.to_mut(), OnUnknownType::AssumeU64).instances > 0
    {
        let place = |d: &Diagnostic| (d.code.clone(), d.line, d.col);
        let mut reported: BTreeSet<_> = res.diagnostics.iter().map(place).collect();
        let specialized = check_items(&copies, None).0;
        for mut d in specialized.diagnostics {
            let depends_on_type = [
                "MVS_",
                "DROP_",
                "AFFINE_",
                "LINEAR_",
                "CONCURRENT_",
                "DATA_RACE_",
                "IMMUTABLE_",
                "CONTAINER_",
                "UNSUPPORTED_MAP_KEY",
                "UNDECLARED_EFFECT",
                "NO_TEXT",
            ]
            .iter()
            .any(|family| d.code.starts_with(family));
            if depends_on_type && reported.insert(place(&d)) {
                // A patch would look for the types of the copy in the source.
                d.auto_patches.clear();
                d.quick_fix = None;
                res.diagnostics.push(d);
            }
        }
    }
    if can_escape {
        let has_errors = res.has_errors();
        res.diagnostics.extend(arenas::escapes(&copies, has_errors));
    }
    res
}

/// Checks each item as it is written, and says whether one has an `arena` or a `spawn` block. A
/// generic function is checked for a type `T` that is not known.
fn check_items(m: &Module, previous: Option<&Module>) -> (CheckResult, bool) {
    let mut structs: BTreeMap<String, StructDef> = BTreeMap::new();
    let mut tables: BTreeMap<String, TableDef> = BTreeMap::new();
    let mut typestates: BTreeMap<String, TypestateDef> = BTreeMap::new();
    let mut effects: BTreeMap<String, EffectDef> = BTreeMap::new();
    let mut fns = BTreeMap::new();
    let mut extern_fns: BTreeMap<String, ExternFnDef> = BTreeMap::new();
    let mut type_aliases: BTreeMap<String, RefinementTypeDef> = BTreeMap::new();
    let mut traits: BTreeMap<String, TraitDef> = BTreeMap::new();
    let mut impl_methods: BTreeMap<(String, String), FnDef> = BTreeMap::new();
    let mut redefined = BTreeSet::new();
    let mut impl_traits: BTreeSet<(String, String)> = BTreeSet::new();

    for item in &m.items {
        match item {
            Item::Struct(s) => {
                structs.insert(s.name.clone(), s.clone());
            }
            Item::Table(t) => {
                tables.insert(t.name.clone(), t.clone());
            }
            Item::Typestate(ts) => {
                typestates.insert(ts.name.clone(), ts.clone());
            }
            Item::Effect(ef) => {
                effects.insert(ef.name.clone(), ef.clone());
            }
            Item::Fn(f) => {
                fns.insert(f.name.clone(), f);
            }
            Item::ExternFn(ef) => {
                extern_fns.insert(ef.name.clone(), ef.clone());
            }
            Item::TypeAlias(td) => {
                type_aliases.insert(td.name.clone(), td.clone());
            }
            Item::Trait(tr) => {
                traits.insert(tr.name.clone(), tr.clone());
            }
            Item::Impl(im) => {
                if !im.trait_name.is_empty() {
                    impl_traits.insert((im.target_ty.clone(), im.trait_name.clone()));
                }
                for mf in &im.methods {
                    let name = (im.target_ty.clone(), mf.name.clone());
                    if impl_methods.insert(name, mf.clone()).is_some() {
                        redefined.insert(format!("{}.{}", im.target_ty, mf.name));
                    }
                }
            }
            Item::Test(_) => {}
        }
    }

    let mut seen_trait_impls: BTreeSet<(String, String)> = BTreeSet::new();
    let mut checker = Checker {
        module: m,
        types: DeclaredTypes::of(m),
        structs,
        tables,
        typestates,
        effects,
        fns,
        extern_fns,
        type_aliases,
        condition_fns: conditions::condition_fns(m),
        traits,
        impl_methods,
        redefined,
        impl_traits,
        handled_effects: Vec::new(),
        closure: None,
        closure_runs: BTreeMap::new(),
        named_closure: None,
        kept: BTreeSet::new(),
        replacements: Default::default(),
        lent: BTreeSet::new(),
        params: BTreeSet::new(),
        in_contract: false,
        contract_from: 0,
        call_graph: None,
        active_type_params: BTreeSet::new(),
        active_type_bounds: BTreeMap::new(),
        can_escape: false,
        body: Body::Function,
        loop_depth: 0,
        next_binding_id: 1,
        block_from: 0,
        block_depth: 0,
        iterated: Vec::new(),
        moves: Moves::default(),
        unconsumed: BTreeSet::new(),
        tails: BTreeMap::new(),
        changes: Vec::new(),
        changes_before: 0,
        in_transit: BTreeSet::new(),
        parallel: 0,
        tasks: 0,
        noting: 0,
        used: Vec::new(),
        performers: Vec::new(),
        performed: BTreeMap::new(),
        handlers: Vec::new(),
        loop_exits: LoopExits::default(),
        closure_code: BTreeMap::new(),
        closure_changes: BTreeMap::new(),
        closures_made: BTreeMap::new(),
        spawned_closures: BTreeSet::new(),
        diagnostics: Vec::new(),
        holes: Vec::new(),
        hole_counter: 0,
    };

    checker
        .diagnostics
        .extend(m.visibility_violations.iter().map(names::unusable_name));

    for (index, item) in m.items.iter().enumerate() {
        match item {
            Item::Fn(f) => {
                if let Some(ef) = checker.extern_fns.get(&f.name).cloned()
                    && ef.trusted_stdlib
                    && !Checker::same_module(&f.origin_module, &ef.origin_module)
                {
                    checker.error(
                            "RESERVED_SYMBOL",
                            &f.name,
                            f.span,
                            format!(
                                "cannot define function '{}' because it collides with private stdlib runtime symbol",
                                f.name
                            ),
                            vec!["rename the user function".into()],
                        );
                }
                match previous.map(|old| scalar::reusable(old, index, f, &checker.fns)) {
                    Some(scalar::Reuse::Whole) => checker.record_pure_scalar(f),
                    Some(scalar::Reuse::Prefix(n)) => checker.check_fn(f, n),
                    None => checker.check_fn(f, 0),
                }
            }
            Item::ExternFn(ef) if matches!(ef.link_name.as_str(), "malloc" | "free") => {
                let ptr = TypeExpr::Named("Ptr".into());
                let (arg, ret) = if ef.link_name == "malloc" {
                    (TypeExpr::U64, ptr)
                } else {
                    (ptr, TypeExpr::Unit)
                };
                if !matches!(ef.params.as_slice(), [p] if p.mode == ParamMode::Read && p.ty == arg)
                    || ef.ret_ty != ret
                {
                    checker.error(
                        "FFI_ABI_MISMATCH",
                        &ef.name,
                        ef.span,
                        format!(
                            "expected extern fn {}(arg: {}) -> {}",
                            ef.link_name,
                            arg.display(),
                            ret.display()
                        ),
                        vec![],
                    );
                }
            }
            Item::Struct(st) if st.name == "Ptr" => checker.error(
                "RESERVED_TYPE",
                &st.name,
                st.span,
                "Ptr is an opaque foreign pointer".into(),
                vec![],
            ),
            Item::Struct(st) => {
                if st.repr != StructRepr::Native
                    && let Some((span, problem)) = checker.repr_problem(st, &mut BTreeSet::new())
                {
                    checker.error("INVALID_REPR", &st.name, span, problem, vec![]);
                }
                let mut visiting = BTreeSet::new();
                if checker.struct_has_cycle(&st.name, &mut visiting) {
                    checker.error(
                        "RECURSIVE_STRUCT",
                        &st.name,
                        st.span,
                        format!("struct '{}' recursively contains itself by value", st.name),
                        vec!["break the cycle using an opaque handle or table key".into()],
                    );
                }
            }
            Item::Impl(im) => {
                if im.trait_name == "Drop" {
                    let valid = matches!(im.methods.as_slice(), [method]
                        if method.name == "drop" && method.ret_ty == TypeExpr::Unit &&
                        matches!(method.params.as_slice(), [p] if p.name == "self" &&
                          p.mode == ParamMode::Read && p.ty == TypeExpr::Named(im.target_ty.clone())));
                    if !valid || !checker.structs.contains_key(&im.target_ty) {
                        checker.error(
                            "INVALID_DROP_IMPL",
                            &im.target_ty,
                            im.span,
                            "Drop requires a unique impl for a struct with fn drop(self) and no result"
                                .into(),
                            vec![],
                        );
                    }
                } else if !im.trait_name.is_empty() && im.trait_name != im.target_ty {
                    let tname = &im.trait_name;
                    if !seen_trait_impls.insert((tname.clone(), im.target_ty.clone())) {
                        checker.error(
                            "DUPLICATE_TRAIT_IMPL",
                            &im.target_ty,
                            im.span,
                            format!(
                                "duplicate implementation of trait `{}` for `{}`",
                                tname, im.target_ty
                            ),
                            vec!["remove the duplicate `impl` block".into()],
                        );
                    }
                    if let Some(tr) = checker.traits.get(tname).cloned() {
                        let self_ty = TypeExpr::parse(&im.target_ty);
                        let self_subst = BTreeMap::from([("Self".to_string(), self_ty)]);
                        let norm_ty = |checker: &Checker, ty: &TypeExpr| -> TypeExpr {
                            let sub = crate::opt::generic_types::subst_type_expr(ty, &self_subst);
                            let res = checker.resolve_alias(&sub).clone();
                            match res {
                                TypeExpr::Named(ref n) => TypeExpr::parse(n),
                                other => other,
                            }
                        };
                        for req_m in &tr.methods {
                            if let Some(imp_m) = im.methods.iter().find(|m| m.name == req_m.name) {
                                if imp_m.params.len() != req_m.params.len() {
                                    checker.error(
                                        "TRAIT_SIGNATURE_MISMATCH",
                                        &im.target_ty,
                                        imp_m.span,
                                        format!(
                                            "method `{}` in `impl {} for {}` has {} parameter(s), but trait `{}` requires {}",
                                            req_m.name,
                                            tname,
                                            im.target_ty,
                                            imp_m.params.len(),
                                            tname,
                                            req_m.params.len()
                                        ),
                                        vec![],
                                    );
                                } else {
                                    for (idx, (rp, ip)) in
                                        req_m.params.iter().zip(&imp_m.params).enumerate()
                                    {
                                        if rp.mode != ip.mode {
                                            checker.error(
                                                "TRAIT_SIGNATURE_MISMATCH",
                                                &im.target_ty,
                                                ip.span,
                                                format!(
                                                    "parameter #{} (`{}`) of `{}` in `impl {} for {}` has mode `{:?}`, expected `{:?}` from trait `{}`",
                                                    idx + 1,
                                                    ip.name,
                                                    req_m.name,
                                                    tname,
                                                    im.target_ty,
                                                    ip.mode,
                                                    rp.mode,
                                                    tname
                                                ),
                                                vec![],
                                            );
                                        }
                                        let rty = norm_ty(&checker, &rp.ty);
                                        let ity = norm_ty(&checker, &ip.ty);
                                        if rty != ity {
                                            checker.error(
                                                "TRAIT_SIGNATURE_MISMATCH",
                                                &im.target_ty,
                                                ip.span,
                                                format!(
                                                    "parameter #{} (`{}`) of `{}` in `impl {} for {}` has type `{}`, expected `{}` from trait `{}`",
                                                    idx + 1,
                                                    ip.name,
                                                    req_m.name,
                                                    tname,
                                                    im.target_ty,
                                                    ity.display(),
                                                    rty.display(),
                                                    tname
                                                ),
                                                vec![],
                                            );
                                        }
                                    }
                                }
                                let hidden = imp_m.uses.iter().filter(|e| !req_m.uses.contains(e));
                                for effect in hidden {
                                    checker.error(
                                        "TRAIT_SIGNATURE_MISMATCH",
                                        &im.target_ty,
                                        imp_m.span,
                                        format!(
                                            "method `{}` in `impl {tname} for {}` uses `{effect}`, but trait `{tname}` does not declare that",
                                            req_m.name, im.target_ty
                                        ),
                                        vec![format!(
                                            "add `{effect}` to `uses {{ ... }}` on `fn {}` in trait `{tname}`",
                                            req_m.name
                                        )],
                                    );
                                }
                                let rret = norm_ty(&checker, &req_m.ret_ty);
                                let iret = norm_ty(&checker, &imp_m.ret_ty);
                                if rret != iret {
                                    checker.error(
                                        "TRAIT_SIGNATURE_MISMATCH",
                                        &im.target_ty,
                                        imp_m.span,
                                        format!(
                                            "method `{}` in `impl {} for {}` returns `{}`, expected `{}` from trait `{}`",
                                            req_m.name,
                                            tname,
                                            im.target_ty,
                                            iret.display(),
                                            rret.display(),
                                            tname
                                        ),
                                        vec![],
                                    );
                                }
                            } else {
                                checker.error(
                                    "TRAIT_MISSING_METHOD",
                                    &im.target_ty,
                                    im.span,
                                    format!(
                                        "impl `{}` for `{}` is missing required trait method `{}`",
                                        tname, im.target_ty, req_m.name
                                    ),
                                    vec![format!(
                                        "implement `fn {}(...)` inside `impl {} for {}`",
                                        req_m.name, tname, im.target_ty
                                    )],
                                );
                            }
                        }
                        for imp_m in &im.methods {
                            if !tr.methods.iter().any(|rm| rm.name == imp_m.name) {
                                checker.error(
                                    "TRAIT_UNKNOWN_METHOD",
                                    &im.target_ty,
                                    imp_m.span,
                                    format!(
                                        "method `{}` is not a member of trait `{}`",
                                        imp_m.name, tname
                                    ),
                                    vec![format!(
                                        "move `{}` to an inherent `impl {} {{ ... }}` block or add it to `trait {}`",
                                        imp_m.name, im.target_ty, tname
                                    )],
                                );
                            }
                        }
                    } else {
                        checker.error(
                            "UNKNOWN_TRAIT",
                            &im.target_ty,
                            im.span,
                            format!("undefined trait '{}'", tname),
                            vec![],
                        );
                    }
                }
                let saved_impl_tps = checker.active_type_params.clone();
                for tp in &im.type_params {
                    checker.active_type_params.insert(tp.clone());
                }
                for mf in &im.methods {
                    if mf.params.first().is_none_or(|p| p.name != "self") {
                        checker.reserve_builtin_module(&im.target_ty, &mf.name, mf.span);
                    }
                    // Skip checking stdlib `Option<T>::unwrap_or` / `Result<T, E>::unwrap_or`
                    // when instantiated with an owned heap handle `T`: uncalled instances must
                    // not reject valid `Option<Vec>` programs, while actual call sites report
                    // `DROP_ALIAS` in `methods.rs`.
                    if mf.origin_module.as_deref() == Some("<stdlib>/std_result")
                        && mf.name == "unwrap_or"
                        && checker.is_owned_heap_handle_ty(&mf.ret_ty)
                    {
                        continue;
                    }
                    checker.check_fn(mf, 0);
                }
                checker.active_type_params = saved_impl_tps;
            }
            Item::Effect(ef) => {
                if builtins::builtin_effects().contains(ef.name.as_str()) {
                    checker.error(
                        "RESERVED_SYMBOL",
                        &ef.name,
                        ef.span,
                        format!("`{}` is a built-in effect", ef.name),
                        vec![format!("rename `{}`", ef.name)],
                    );
                } else {
                    for op in &ef.ops {
                        checker.reserve_builtin_module(&ef.name, &op.name, op.span);
                    }
                }
            }
            Item::TypeAlias(td) => {
                let body = Block {
                    stmts: Vec::new(),
                    tail: None,
                    span: td.span,
                };
                let mut synth = FnDef::of_body(td.name.clone(), &m.name, body, td.span);
                synth.origin_module.clone_from(&td.origin_module);
                synth.params.push(Param {
                    name: "self".into(),
                    ty: td.base_ty.clone(),
                    mode: ParamMode::Read,
                    span: td.span,
                });
                synth.requires.push(td.predicate.clone());
                checker.check_fn(&synth, 0);
            }
            Item::Test(t) => {
                let name = format!("test::{}", t.name);
                let mut synth = FnDef::of_body(name, &m.name, t.body.clone(), t.span);
                synth.origin_module.clone_from(&t.origin_module);
                synth.uses = builtins::all_effects(m).into_iter().collect();
                checker.check_fn(&synth, 0);
            }
            _ => {}
        }
    }

    checker.check_arms();
    checker.check_replacements();

    let res = CheckResult {
        diagnostics: checker.diagnostics,
        holes: checker.holes,
        stopped: false,
    };
    (res, checker.can_escape)
}

struct Checker<'m> {
    module: &'m Module,
    types: DeclaredTypes,
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    effects: BTreeMap<String, EffectDef>,
    fns: BTreeMap<String, &'m FnDef>,
    extern_fns: BTreeMap<String, ExternFnDef>,
    type_aliases: BTreeMap<String, RefinementTypeDef>,
    condition_fns: BTreeMap<String, String>,
    traits: BTreeMap<String, TraitDef>,
    impl_methods: BTreeMap<(String, String), FnDef>,
    /// The methods with two definitions, as `Type.method`.
    redefined: BTreeSet<String>,
    impl_traits: BTreeSet<(String, String)>,
    handled_effects: Vec<Handled>,
    closure: Option<ClosureFrame>,
    /// What the closures in variables do, for each use that is already checked.
    closure_runs: BTreeMap<RunKey, ClosureRun>,
    /// The closure that a `let` gives a name. What it does counts where that name is used.
    named_closure: Option<Span>,
    /// The new values that something takes, by the place of the expression that makes each.
    kept: BTreeSet<effects::Place>,
    replacements: lending::Replacements,
    /// The variables that hold what the caller of the function only lent to it.
    lent: BTreeSet<usize>,
    /// The parameters of the function.
    params: BTreeSet<usize>,
    /// Whether the code is a part of a contract, also inside of its blocks and closures.
    in_contract: bool,
    /// A contract only borrows the variables with a smaller binding id.
    contract_from: usize,
    /// Built when it matters for the first time whether a function changes a table.
    call_graph: Option<CallGraph>,
    active_type_params: BTreeSet<String>,
    active_type_bounds: BTreeMap<String, Vec<String>>,
    /// Whether some code can use a value after its end: that of an `arena` or a task.
    can_escape: bool,
    /// The code that a `return` ends here.
    body: Body,
    /// The loops around the code, inside of its `body`.
    loop_depth: usize,
    next_binding_id: usize,
    /// The first binding id of the block around the code, and how many blocks of the function are.
    block_from: usize,
    block_depth: usize,
    /// The `for` loops around the code that go through a container.
    iterated: Vec<loans::Iterated>,
    moves: Moves,
    /// Linear parameters still live at an earlier return from the function.
    unconsumed: BTreeSet<usize>,
    /// By the place of the value of a block or an arm.
    tails: BTreeMap<(usize, usize, usize, usize), Tail>,
    /// The variables that the code so far changed or moved, in this order, and whether it moved them.
    changes: Vec<(usize, bool)>,
    /// How many of the `changes` came before the statement or the block value that is checked now.
    changes_before: usize,
    /// The variables whose value the unfinished expressions around the code have moved.
    in_transit: BTreeSet<usize>,
    /// How many blocks around the code run at the same time as other code, and how many of these are
    /// tasks.
    parallel: usize,
    tasks: usize,
    /// Whether something around the code asks what it uses.
    noting: usize,
    /// What the code uses so far, if something asks that.
    used: races::Uses,
    /// The code around this code whose effects are collected, from the outside in.
    performers: Vec<performed::Performer>,
    /// What the functions so far perform.
    performed: BTreeMap<performed::FnPlace, performed::Performs>,
    handlers: Vec<performed::Handler>,
    loop_exits: LoopExits,
    /// By the binding id of the variable that holds the closure.
    closure_code: BTreeMap<usize, Rc<ClosureCode>>,
    /// What each of these closures can change when it runs.
    closure_changes: BTreeMap<usize, BTreeSet<loans::Change>>,
    /// By the place of its body: what a closure borrows and changes.
    closures_made: BTreeMap<(usize, usize, usize, usize), Held>,
    /// The closures already looked into for one use of a closure in a `spawn` block.
    spawned_closures: BTreeSet<usize>,
    diagnostics: Vec<Diagnostic>,
    holes: Vec<TypedHoleInfo>,
    hole_counter: usize,
}

/// What a block or an arm gives to the code around it.
struct Tail {
    /// Whether something else owns it.
    is_borrowed: bool,
    held: Held,
}

#[derive(Clone, PartialEq)]
struct Move {
    line: usize,
    /// The value was moved by its name in this variable, not by the name in another one.
    direct: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum StateAlias {
    Binding(usize),
    BranchResult((usize, usize, usize, usize)),
}

type PendingStates = BTreeMap<usize, BTreeSet<StateAlias>>;

/// What is known about the values of the variables at one point of a function.
#[derive(Clone, Default, PartialEq)]
struct Moves {
    /// The variables whose value was moved on at least one path.
    moved: BTreeMap<usize, Move>,
    /// Each linear take parameter still owed on some path, with the names that
    /// refer to its original value on every path where it is still owed.
    pending: PendingStates,
    /// Two variables that have the same value on one of the paths to this point, or of which one
    /// borrows from the other.
    shared: Pairs,
    /// The variables that an assignment gave a value which another one owns.
    borrowed: BTreeSet<usize>,
    loans: Loans,
}

/// Pairs of variables. `b` is a bit at `(a, b / 64)` and `a` is one at `(b, a / 64)`, because the
/// pairs of many variables are copied at each branch.
#[derive(Clone, Default, PartialEq)]
struct Pairs(BTreeMap<(usize, usize), u64>);

impl Pairs {
    fn insert(&mut self, a: usize, b: usize) {
        for (a, b) in [(a, b), (b, a)] {
            *self.0.entry((a, b / 64)).or_default() |= 1 << (b % 64);
        }
    }

    fn others(&self, var: usize) -> impl Iterator<Item = usize> + '_ {
        let words = self.0.range((var, 0)..=(var, usize::MAX));
        words.flat_map(|((_, word), bits)| {
            let set = (0..64).filter(move |bit| bits >> bit & 1 == 1);
            set.map(move |bit| word * 64 + bit)
        })
    }

    fn remove_all_of(&mut self, var: usize) {
        for other in self.others(var).collect::<Vec<_>>() {
            for (a, b) in [(var, other), (other, var)] {
                if let Entry::Occupied(mut bits) = self.0.entry((a, b / 64)) {
                    *bits.get_mut() &= !(1 << (b % 64));
                    if *bits.get() == 0 {
                        bits.remove();
                    }
                }
            }
        }
    }

    fn join(&mut self, other: &Pairs) {
        for (place, bits) in &other.0 {
            *self.0.entry(*place).or_default() |= bits;
        }
    }

    fn among(&self, vars: &BTreeSet<usize>) -> Pairs {
        let mut pairs = Pairs::default();
        for a in vars {
            for b in self.others(*a).filter(|b| b > a && vars.contains(b)) {
                pairs.insert(*a, b);
            }
        }
        pairs
    }
}

/// The code of a `while` that runs before each turn, and once more after the last one.
struct LoopHead<'a, C> {
    cond: &'a Expr,
    /// Checks the condition and the contract of the loop.
    check: &'a dyn Fn(&mut C, &mut BTreeMap<String, VarInfo>),
}

/// The moves on each path that jumps out of the body of the current loop.
#[derive(Default)]
struct LoopExits {
    breaks: Vec<Moves>,
    continues: Vec<Moves>,
}

impl Moves {
    fn state_alias(&mut self, target: StateAlias, value: &Expr, env: &BTreeMap<String, VarInfo>) {
        if self.pending.is_empty() {
            return;
        }
        let source = match value.transparent() {
            Expr::Var(name, _) => env.get(name).map(|v| StateAlias::Binding(v.binding_id)),
            Expr::IfExpr { span, .. } | Expr::Match { span, .. } => {
                Some(StateAlias::BranchResult(span.place()))
            }
            _ => None,
        };
        for aliases in self.pending.values_mut() {
            if source.is_some_and(|s| aliases.contains(&s)) {
                aliases.insert(target);
            } else {
                aliases.remove(&target);
            }
        }
    }

    fn on_condition(&mut self, cond: &Expr, truth: bool) {
        if matches!(cond.transparent(), Expr::BoolLit(b, _) if *b != truth) {
            self.pending.clear();
        }
    }

    fn join_pending(&mut self, other: &PendingStates) {
        for (param, aliases) in other {
            self.pending
                .entry(*param)
                .and_modify(|here| here.retain(|name| aliases.contains(name)))
                .or_insert_with(|| aliases.clone());
        }
    }

    fn aliases(&self, sources: impl IntoIterator<Item = usize>) -> BTreeSet<usize> {
        let mut others = BTreeSet::new();
        for source in sources {
            others.insert(source);
            others.extend(self.shared.others(source));
        }
        others
    }

    /// Gives `var` a new value, which it shares with the variables `others`.
    fn set_value(&mut self, var: usize, others: BTreeSet<usize>) {
        self.shared.remove_all_of(var);
        for other in others.into_iter().filter(|other| *other != var) {
            self.shared.insert(var, other);
        }
        self.moved.remove(&var);
        self.borrowed.remove(&var);
    }

    /// Moves the value of `var` away from all variables that share it.
    fn move_value(&mut self, var: usize, line: usize) {
        // A possible alias suffices to forbid reuse, but cannot prove consumption.
        self.pending
            .retain(|_, aliases| !aliases.contains(&StateAlias::Binding(var)));
        let direct = Move { line, direct: true };
        self.moved.entry(var).or_insert(direct).direct = true;
        for other in self.shared.others(var) {
            let direct = false;
            (self.moved.entry(other)).or_insert(Move { line, direct });
        }
    }

    /// What can be true after one of the `paths` to the same point. `None` if there is no path.
    fn after_paths(mut paths: impl Iterator<Item = Moves>) -> Option<Moves> {
        let mut moves = paths.next()?;
        paths.for_each(|path| moves.join(&path));
        Some(moves)
    }

    fn after_branches(mut self, paths: impl Iterator<Item = Moves>) -> Moves {
        // Keep checking unreachable code with the old bindings, without
        // manufacturing another return path after all branches have left.
        self.pending.clear();
        Self::after_paths(paths).unwrap_or(self)
    }

    /// Adds what can be true on another path to the same point.
    fn join(&mut self, other: &Moves) {
        self.join_pending(&other.pending);
        for (var, there) in &other.moved {
            let here = self.moved.entry(*var).or_insert_with(|| there.clone());
            here.direct |= there.direct;
        }
        self.shared.join(&other.shared);
        self.borrowed.extend(&other.borrowed);
        self.loans.join(&other.loans);
    }

    /// What the next turn of a loop starts with after this one, for the variables `outer` from
    /// before the loop. A direct move of one of them is an error, so it is not here.
    fn for_next_turn(&self, outer: &BTreeSet<usize>) -> Moves {
        let moved = self.moved.iter();
        let moved = moved.filter(|(var, m)| !m.direct && outer.contains(var));
        let mut pending = self.pending.clone();
        for aliases in pending.values_mut() {
            aliases.retain(|a| matches!(a, StateAlias::Binding(id) if outer.contains(id)));
        }
        Moves {
            pending,
            moved: moved.map(|(var, m)| (*var, m.clone())).collect(),
            shared: self.shared.among(outer),
            borrowed: self.borrowed.intersection(outer).copied().collect(),
            loans: self.loans.among(outer),
        }
    }
}

impl Checker<'_> {
    pub(super) fn same_module(caller: &Option<String>, target: &Option<String>) -> bool {
        target.is_none() || caller == target
    }

    pub(super) fn peel_transparent_expr(e: &Expr) -> &Expr {
        e.transparent()
    }

    pub(super) fn new_var(
        &mut self,
        ty: TypeExpr,
        mutable: bool,
        linear: bool,
        owned: bool,
    ) -> VarInfo {
        let id = self.next_binding_id;
        self.next_binding_id += 1;
        VarInfo {
            binding_id: id,
            ty,
            guessed: false,
            unwritten_elems: false,
            match_bounds: None,
            mutable,
            linear,
            owned,
            moved: false,
            moved_line: None,
        }
    }

    /// Adds a variable to `env`. In `T.push(x)` or `T[i]` the passes do not agree on what `T` is
    /// if it is a variable and also one of the names refused here. The condition of a type is
    /// checked in the function with the value, where a variable would hide what it calls.
    pub(super) fn bind(
        &mut self,
        env: &mut BTreeMap<String, VarInfo>,
        name: &str,
        var: VarInfo,
        f: &FnDef,
        span: Span,
    ) {
        let other_meaning = if builtins::is_module(name) {
            Some("a built-in module".to_string())
        } else if self.tables.contains_key(name) {
            Some("a table".into())
        } else if self.effects.contains_key(name) {
            Some("an effect".into())
        } else {
            let ty = self.condition_fns.get(name);
            ty.map(|ty| format!("a function that the condition of type `{ty}` calls"))
        };
        if let Some(other_meaning) = other_meaning {
            self.error(
                "RESERVED_SYMBOL",
                &f.name,
                span,
                format!("variable `{name}` has the name of {other_meaning}"),
                vec![format!("rename the variable `{name}`")],
            );
        }
        env.insert(name.to_string(), var);
    }

    pub(super) fn mark_var_moved(
        &mut self,
        env: &mut BTreeMap<String, VarInfo>,
        name: &str,
        span: Span,
    ) {
        if let Some(info) = env.get(name) {
            self.changes.push((info.binding_id, true));
            self.note_whole((name, info), How::Moves, span);
            self.moves.move_value(info.binding_id, span.line);
            self.sync_env_moved(env);
        }
    }

    /// Notes that the variable `var` gets the `value`. Aliases of a linear state share its
    /// move even when the state owns no memory.
    pub(super) fn note_value(
        &mut self,
        var: &VarInfo,
        value: &Expr,
        gets: Gets,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let value = Self::peel_transparent_expr(value);
        if var.mutable {
            self.check_borrowed_change(value, &var.ty, f, env, value.span());
        } else {
            self.note_borrow(var.binding_id..var.binding_id + 1, value, env);
        }
        self.note_loans(var, value, gets, env);
        let tracks_moves = |ty| {
            self.is_linear_type(ty) || self.is_owned_heap_handle_ty(ty) || closure_sig(ty).is_some()
        };
        if !tracks_moves(&var.ty) {
            return;
        }
        let mut names = BTreeSet::new();
        let mut sources: Vec<_> = self.roots(value, env).iter().map(|root| root.var).collect();
        if matches!(value, Expr::Closure { .. }) {
            collect_free_vars_expr(value, &BTreeSet::new(), &mut names);
            let captured = names
                .iter()
                .filter_map(|name| env.get(name.strip_prefix("fn:").unwrap_or(name)));
            let captured = captured.filter(|source| tracks_moves(&source.ty));
            sources.extend(captured.map(|source| source.binding_id));
        }
        let mut others = self.moves.aliases(sources);
        self.moves
            .state_alias(StateAlias::Binding(var.binding_id), value, env);
        // Nothing moves a closure, so two of them do not have to know each other.
        if closure_sig(&var.ty).is_some() {
            others.retain(|other| !self.closure_code.contains_key(other));
        }
        self.moves.set_value(var.binding_id, others);
        let code = match value {
            Expr::Closure { params, body, .. } => {
                let names = names.iter().map(|n| n.strip_prefix("fn:").unwrap_or(n));
                Some(Rc::new(ClosureCode {
                    in_contract: self.in_contract,
                    params: params.clone(),
                    body: (**body).clone(),
                    env: names
                        .filter_map(|name| env.get_key_value(name))
                        .map(|(name, info)| (name.clone(), info.clone()))
                        .collect(),
                }))
            }
            Expr::Var(name, _) => env
                .get(name)
                .and_then(|same| self.closure_code.get(&same.binding_id))
                .cloned(),
            _ => None,
        };
        if let Some(code) = code {
            self.closure_code.insert(var.binding_id, code);
        }
    }

    /// Whether the type of `e` can come from a type that is guessed.
    pub(super) fn is_guess(e: &Expr, env: &BTreeMap<String, VarInfo>) -> bool {
        let mut used = BTreeSet::new();
        collect_free_vars_expr(e, &BTreeSet::new(), &mut used);
        let is_closure =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if n.starts_with("__Closure<"));
        used.iter().any(|name| match name.strip_prefix("fn:") {
            Some(callee) => env.get(callee).is_some_and(|info| is_closure(&info.ty)),
            None => env.get(name).is_some_and(|info| info.guessed),
        })
    }

    /// Whether `found` can be a wrong type for `e`, because a closure has no types for its
    /// parameters. Only `u64` is a guess, and what is made of it: `-x`, `[x]`.
    pub(super) fn is_guessed_ty(
        e: &Expr,
        found: &TypeExpr,
        env: &BTreeMap<String, VarInfo>,
    ) -> bool {
        matches!(found, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Named(_))
            && Self::is_guess(e, env)
    }

    /// Refuses to run a closure when a value that it borrows is gone. `closure` is its binding id.
    pub(super) fn refuse_moved_closure(
        &mut self,
        (name, closure): (&str, usize),
        f: &FnDef,
        span: Span,
    ) {
        if self.refuse_expired_element(name, closure, f, span) {
            return;
        }
        if let Some(Move { line, .. }) = self.moves.moved.get(&closure) {
            self.error(
                "AFFINE_USE_AFTER_MOVE",
                &f.name,
                span,
                format!("this closure uses a value that was moved at line {line}"),
                vec!["run the closure before the value is moved".into()],
            );
        }
    }

    pub(super) fn sync_env_moved(&self, env: &mut BTreeMap<String, VarInfo>) {
        for info in env.values_mut() {
            if let Some(Move { line, .. }) = self.moves.moved.get(&info.binding_id) {
                info.moved = true;
                info.moved_line.get_or_insert(*line);
            }
        }
    }

    pub fn expr_always_terminates(e: &Expr) -> bool {
        crate::ast::expr_always_terminates(e)
    }

    pub(super) fn is_container_ty(&self, ty: &TypeExpr) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Named(n) => {
                matches!(n.as_str(), "Vec" | "Map" | "StrMap")
                    || (n.starts_with("Vec<") && n.ends_with('>'))
                    || (n.starts_with("Map<") && n.ends_with('>'))
            }
            _ => false,
        }
    }

    /// Whether the value of `arm` is a field of the variant that its pattern binds.
    pub(super) fn moves_out_of_variant(arm: &MatchArm) -> bool {
        let Pattern::Variant { bind: Some(b), .. } = &arm.pattern else {
            return false;
        };
        let Expr::FieldAccess { expr, .. } = Self::peel_transparent_expr(&arm.body) else {
            return false;
        };
        matches!(Self::peel_transparent_expr(expr), Expr::Var(v, _) if v == b)
    }

    /// The variables that a closure captures out of `env`. It can run more than once, so it only
    /// borrows them.
    pub(super) fn captured_env(
        &self,
        env: &BTreeMap<String, VarInfo>,
    ) -> BTreeMap<String, VarInfo> {
        let mut captured = env.clone();
        for info in captured.values_mut() {
            info.owned &= !self.is_owned_heap_handle_ty(&info.ty);
        }
        captured
    }

    /// The type of the `body` of a closure that sees the variables of `env`, and what it does.
    pub(super) fn check_closure_body(
        &mut self,
        body: &Expr,
        f: &FnDef,
        active_tier: Tier,
        mut env: BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> (TypeExpr, ClosureFacts) {
        let before = self.diagnostics.len();
        let moves = self.moves.clone();
        let loans = self.captured_loans(body, &env);
        self.keep(body);
        let (ty, facts) = self.in_closure(|checker| {
            checker.in_value_body(("a closure", expected), body, f, |checker| {
                let ty = checker.check_expr(body, f, active_tier, &mut env, expected, in_contract);
                (Self::is_guessed_ty(body, &ty, &env), ty)
            })
        });
        // What it assigns to a variable that it captures changes only its own copy.
        self.moves = moves;
        self.note_closure(body, loans, &facts);
        let in_body = self.diagnostics.len();
        self.check_gives(body, &ty, Goes::Out("from this closure"), f, &env);
        for (nth, d) in self.diagnostics.iter_mut().enumerate().skip(before) {
            let is_borrow =
                d.code == "MVS_BORROW_ESCAPE_RETURN" || d.code == "MVS_MOVE_FROM_BORROW";
            if is_borrow || nth >= in_body {
                // `take` in the signature of the function would not change this.
                d.auto_patches.clear();
                d.suggestions = vec![
                    "a closure can run many times and only borrows what it \
                                      uses: use the value outside of the closure, or make a new \
                                      one in it"
                        .into(),
                ];
            }
        }
        (ty, facts)
    }

    pub(super) fn types_branch_compatible(&self, t1: &TypeExpr, t2: &TypeExpr) -> bool {
        if self.type_assignable(t1, t2) || self.type_assignable(t2, t1) {
            return true;
        }
        let r1 = self.resolve_alias(t1);
        let r2 = self.resolve_alias(t2);
        if let (TypeExpr::Typestate(e1, _), TypeExpr::Typestate(e2, _)) = (r1, r2)
            && e1 == e2
            && self.typestates.get(e1).is_some_and(|ts| !ts.is_linear)
        {
            return true;
        }
        false
    }

    /// Keep the wider branch type when assignment is possible in only one direction.
    pub(super) fn join_branch_types(&self, first: TypeExpr, next: TypeExpr) -> TypeExpr {
        if !self.type_assignable(&next, &first) && self.type_assignable(&first, &next) {
            next
        } else {
            first
        }
    }

    fn is_linear_type(&self, ty: &TypeExpr) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Typestate(name, _) => self
                .typestates
                .get(name)
                .map(|ts| ts.is_linear)
                .unwrap_or(true),
            TypeExpr::Union(v) => v.iter().any(|t| self.is_linear_type(t)),
            _ => false,
        }
    }

    fn error(&mut self, code: &str, sym: &str, span: Span, msg: String, suggestions: Vec<String>) {
        self.error_with_fix(code, sym, span, msg, suggestions, None);
    }

    fn error_with_fix(
        &mut self,
        code: &str,
        sym: &str,
        span: Span,
        msg: String,
        suggestions: Vec<String>,
        quick_fix: Option<crate::parser::QuickFix>,
    ) {
        let auto_patches = derive_auto_patches(code, sym, span.line, &msg, &suggestions);
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            severity: "ERROR".into(),
            symbol: sym.into(),
            line: span.line,
            col: span.col,
            message: msg,
            suggestions,
            quick_fix,
            auto_patches,
        });
    }

    /// Refuses `Clock.unix_seconds` as the name of a user's operation. Every engine reads that call as one
    /// of the built-in module.
    fn reserve_builtin_module(&mut self, module: &str, method: &str, span: Span) {
        if builtins::is_module(module) {
            self.error(
                "RESERVED_SYMBOL",
                module,
                span,
                format!("`{module}.{method}` calls the built-in module `{module}`"),
                vec![format!("rename `{module}`")],
            );
        }
    }

    pub(in crate::verify::check) fn classify_try_ty(
        &self,
        ty: &TypeExpr,
    ) -> Option<crate::verify::expr_ty::TryKind> {
        let by_name = |name: &str| {
            if let Some(ts) = self.typestates.get(name) {
                return crate::verify::expr_ty::classify_try_variants(
                    name,
                    &ts.variants,
                    &BTreeMap::new(),
                );
            }
            let (base, args) = crate::opt::generic_types::parse_generic_inst_str(name)?;
            let ts = self.typestates.get(&base)?;
            let subst: BTreeMap<String, TypeExpr> =
                ts.type_params.iter().cloned().zip(args).collect();
            crate::verify::expr_ty::classify_try_variants(name, &ts.variants, &subst)
        };
        let resolved = self.resolve_alias(ty);
        let inner = match resolved {
            TypeExpr::Secret(_, i) | TypeExpr::Tainted(i) => self.resolve_alias(i),
            other => other,
        };
        match inner {
            TypeExpr::Named(n) => by_name(n),
            TypeExpr::Typestate(ts, arg) => {
                if let Some(tdef) = self.typestates.get(ts)
                    && tdef.variants.iter().any(|v| v.name == *arg)
                {
                    return crate::verify::expr_ty::classify_try_variants(
                        ts,
                        &tdef.variants,
                        &BTreeMap::new(),
                    );
                }
                by_name(&format!("{ts}<{arg}>")).or_else(|| by_name(ts))
            }
            _ => None,
        }
    }

    /// Checks the signature, the contract and the body of `f`.
    fn check_fn_code(&mut self, f: &FnDef, prefix: usize) {
        // Check each returned owner for borrow escape on the same edges used by cleanup.
        let mut normalized;
        let f = if self.type_needs_drop(&f.ret_ty) {
            normalized = f.clone();
            normalized.body.split_owner_returns(true);
            &normalized
        } else {
            f
        };
        if f.memo && !f.uses.is_empty() {
            self.error(
                "MEMO_IMPURE_FN",
                &f.name,
                f.span,
                format!(
                    "@memo function '{}' must be pure (cannot declare `uses {{ {} }}`)",
                    f.name,
                    f.uses.join(", ")
                ),
                vec!["remove side effects from @memo function or remove @memo annotation".into()],
            );
        }
        if let Some(p) = f.params.iter().find(|p| p.mode == ParamMode::Mut)
            && f.memo
        {
            self.error(
                "MEMO_IMPURE_FN",
                &f.name,
                f.span,
                format!(
                    "@memo function '{}' must be pure, but a cached call would not change `mut {}`",
                    f.name, p.name
                ),
                vec!["return the new value or remove @memo annotation".into()],
            );
        }
        self.active_type_params = f.type_params.iter().cloned().collect();
        self.active_type_bounds.clear();
        for (tp, tr) in &f.type_bounds {
            self.active_type_bounds
                .entry(tp.clone())
                .or_default()
                .push(tr.clone());
        }
        self.moves = Moves::default();
        self.unconsumed.clear();
        self.tails.clear();
        self.closure_code.clear();
        self.closure_runs.clear();
        self.closure_changes.clear();
        self.closures_made.clear();
        self.lent.clear();
        self.kept.clear();
        self.params.clear();
        let mut env: BTreeMap<String, VarInfo> = BTreeMap::new();
        let mut linear_params = Vec::new();
        for p in &f.params {
            let linear = p.mode == ParamMode::Take || self.is_linear_type(&p.ty);
            if p.mode == ParamMode::Take {
                self.require_drop_effects(&p.ty, f, p.span);
            }
            let owned = p.mode == ParamMode::Take || !self.is_owned_heap_handle_ty(&p.ty);
            let vi = self.new_var(
                p.ty.clone(),
                p.mode == ParamMode::Mut || p.mode == ParamMode::Take,
                linear,
                owned,
            );
            if p.mode == ParamMode::Read {
                self.lent.insert(vi.binding_id);
            }
            if p.mode == ParamMode::Take && self.is_linear_type(&p.ty) {
                let id = vi.binding_id;
                linear_params.push((id, p));
                self.moves
                    .pending
                    .insert(id, BTreeSet::from([StateAlias::Binding(id)]));
            }
            self.params.insert(vi.binding_id);
            self.bind(&mut env, &p.name, vi, f, p.span);
        }

        // Typecheck requires clauses (read-only)
        for req in &f.requires {
            self.check_condition("requires", req, f, f.tier, &env);
        }

        for req in &f.requires {
            self.refine_match_bounds(&mut env, req, true);
        }

        if let Some(dec) = &f.decreases {
            self.check_decreases("function", dec, f, f.tier, &env);
        }

        // Typecheck ensures clauses
        let mut ens_env = env.clone();
        if let Some(ref bind) = f.ensures_bind {
            if env.contains_key(bind) {
                self.error(
                    "ENSURES_SHADOW",
                    &f.name,
                    f.span,
                    format!("the `ensures` result '{bind}' shadows a function parameter"),
                    vec!["give the result a different name".into()],
                );
            } else {
                let vi = self.new_var(f.ret_ty.clone(), false, false, true);
                self.bind(&mut ens_env, bind, vi, f, f.span);
            }
        }
        for ens in &f.ensures {
            self.check_condition("ensures", ens, f, f.tier, &ens_env);
        }

        // Check body
        if let Some(tail) = &f.body.tail {
            self.keep(tail);
        }
        self.block_depth = 0;
        let body_ty = self.check_block_from(&f.body, f, f.tier, &mut env, Some(&f.ret_ty), prefix);
        if let Some(tail) = &f.body.tail {
            let place = format!("from '{}'", f.name);
            self.check_gives(tail, &body_ty, Goes::Out(&place), f, &env);
        }
        if f.body.tail.is_some() && !self.type_assignable(&body_ty, &f.ret_ty) {
            self.error(
                "RETURN_TYPE_MISMATCH",
                &f.name,
                f.body.span,
                format!(
                    "function '{}' expects return type {}, but body evaluates to {}",
                    f.name,
                    f.ret_ty.display(),
                    body_ty.display()
                ),
                vec![
                    self.take_out_advice(&body_ty, Some(&f.ret_ty))
                        .unwrap_or_else(|| {
                            format!("return a value compatible with {}", f.ret_ty.display())
                        }),
                ],
            );
        }

        if f.body.tail.is_none()
            && !matches!(self.resolve_alias(&f.ret_ty), TypeExpr::Unit)
            && !never_reaches_end(&f.body)
        {
            self.error(
                "MISSING_RETURN",
                &f.name,
                f.body.span,
                format!(
                    "function '{}' returns {}, but it can end without a value",
                    f.name,
                    f.ret_ty.display()
                ),
                vec!["end every path with a value or with `return ...;`".into()],
            );
        }

        for (id, p) in linear_params {
            if self.unconsumed.contains(&id) || self.moves.pending.contains_key(&id) {
                self.error(
                    "LINEAR_UNCONSUMED_STATE",
                    &f.name,
                    p.span,
                    format!(
                        "linear typestate parameter '{}' ({}) must be consumed or transitioned before returning",
                        p.name,
                        p.ty.display()
                    ),
                    vec![format!(
                        "transition '{}' into a next state variant or pass it with `take {}`",
                        p.name, p.name
                    )],
                );
            }
        }
    }

    /// Checks the `head` of a loop again, after a turn that ends with `moves`. Reports nothing, but
    /// gives what is refused only now, and the moves after the head.
    fn check_next_head(
        &mut self,
        head: &LoopHead<'_, Self>,
        moves: Moves,
        outer: &BTreeMap<String, VarInfo>,
    ) -> (Vec<Diagnostic>, Moves) {
        if moves.loans.is_empty() {
            return (Vec::new(), moves);
        }
        let before = std::mem::replace(&mut self.moves, moves);
        let (used, holes) = (self.used.len(), self.hole_counter);
        let mut env = outer.clone();
        let ((), mut found) = self.quietly(|checker| (head.check)(checker, &mut env));
        found.retain(|d| d.code == "DROP_EXPIRED_BORROW");
        self.used.truncate(used);
        self.hole_counter = holes;
        (found, std::mem::replace(&mut self.moves, before))
    }

    /// Checks the `body` of a loop, which sees the variables of `body_env`. A `while` has a `head`,
    /// which is checked already for the first turn. Before the loop there were the variables of
    /// `outer`, with the values of `before`.
    fn check_loop_body(
        &mut self,
        head: Option<LoopHead<'_, Self>>,
        body: &Block,
        f: &FnDef,
        active_tier: Tier,
        body_env: &BTreeMap<String, VarInfo>,
        (outer, before): (&BTreeMap<String, VarInfo>, &Moves),
    ) {
        // With what the condition of a `while` moved.
        let mut no_turn = self.moves.clone();
        if let Some(head) = &head {
            self.moves.on_condition(head.cond, true);
            no_turn.on_condition(head.cond, false);
        }
        let taken_by_cond = |var: &usize| {
            let moved = |moves: &Moves| moves.moved.get(var).is_some_and(|m| m.direct);
            moved(&no_turn) && !moved(before)
        };
        let outer_exits = std::mem::take(&mut self.loop_exits);
        let reported = (self.diagnostics.len(), self.holes.len(), self.hole_counter);
        let used = self.used.len();
        self.loop_depth += 1;
        let outer_vars = outer.values().map(|var| var.binding_id).collect();
        // The last time that the head runs, no turn follows.
        let mut last_head = None;
        let (next_turn, breaks) = loop {
            let start = self.moves.clone();
            let mut env = body_env.clone();
            self.sync_env_moved(&mut env);
            self.check_block(body, f, active_tier, &mut env, None);
            let exits = std::mem::take(&mut self.loop_exits);
            let end = (!block_always_leaves(body)).then(|| self.moves.clone());
            let next_turn = Moves::after_paths(exits.continues.into_iter().chain(end));
            let mut next = start.clone();
            if let Some(moves) = &next_turn {
                let mut moves = moves.for_next_turn(&outer_vars);
                if let Some(head) = &head {
                    let (found, after) = self.check_next_head(head, moves.clone(), outer);
                    moves.join(&after.for_next_turn(&outer_vars));
                    last_head = Some((found, after));
                }
                next.join(&moves);
            }
            if next == start {
                break (next_turn, exits.breaks);
            }
            self.moves = next;
            self.diagnostics.truncate(reported.0);
            self.holes.truncate(reported.1);
            self.hole_counter = reported.2;
            self.used.truncate(used);
        };
        self.loop_depth -= 1;
        self.loop_exits = outer_exits;
        self.moves = before.clone();
        self.moves.pending.clear();
        if let Some(moves) = next_turn {
            if moves.borrowed.iter().any(taken_by_cond) {
                self.error(
                    "MVS_MOVE_FROM_BORROW",
                    &f.name,
                    body.span,
                    "the condition of this loop takes a value that the body only borrows".into(),
                    vec!["make a new value for the next turn".into()],
                );
            }
            let cond = head.as_ref().map(|head| head.cond);
            self.check_loop_moves(cond, body, f, outer, &moves);
            self.moves.join(&moves);
            // A for-in snapshot still needs its borrowed elements on the next turn.
            // Paths ending in break or return do not reach this point.
            for (name, var) in body_env {
                if !outer_vars.contains(&var.binding_id) {
                    self.refuse_next_element(name, var.binding_id, f, body.span);
                }
            }
        }
        if let Some((found, after)) = last_head {
            for d in found {
                let is_same =
                    |old: &Diagnostic| (&old.code, old.line, old.col) == (&d.code, d.line, d.col);
                if !self.diagnostics.iter().any(is_same) {
                    self.diagnostics.push(d);
                }
            }
            self.moves.loans.join(&after.loans);
        }
        if let Some(head) = &head {
            // Only a break can reach the code after a `while true`.
            self.moves.on_condition(head.cond, false);
        }
        for path in breaks.iter().chain([&no_turn]) {
            self.moves.join(path);
        }
        // The variables of the last turn are gone.
        self.moves.loans = self.moves.loans.among(&outer_vars);
    }

    /// Refuses the `moves` in the `body` of a loop that are not possible in the next turn, too. The
    /// body can give a new value to a variable that was not moved by its name, but only after the
    /// `cond` of a `while` reads it. `self.moves` are from before the loop.
    fn check_loop_moves(
        &mut self,
        cond: Option<&Expr>,
        body: &Block,
        f: &FnDef,
        outer: &BTreeMap<String, VarInfo>,
        moves: &Moves,
    ) {
        let mut in_cond = BTreeSet::new();
        if let Some(cond) = cond {
            collect_free_vars_expr(cond, &BTreeSet::new(), &mut in_cond);
        }
        for (name, owner) in outer {
            let moved = moves.moved.get(&owner.binding_id);
            if moved.is_some_and(|m| m.direct || in_cond.contains(name))
                && !self.moves.moved.contains_key(&owner.binding_id)
                && self.is_owned_heap_handle_ty(&owner.ty)
            {
                self.error(
                    "AFFINE_USE_AFTER_MOVE",
                    &f.name,
                    body.span,
                    format!(
                        "cannot move outer owned value '{}' inside loop (would be moved again on next iteration)",
                        name
                    ),
                    vec!["construct the value inside the loop or exit after transferring ownership".into()],
                );
            }
        }
    }

    fn check_block(
        &mut self,
        blk: &Block,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected_tail: Option<&TypeExpr>,
    ) -> TypeExpr {
        self.check_block_from(blk, f, active_tier, env, expected_tail, 0)
    }

    fn check_block_from(
        &mut self,
        blk: &Block,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected_tail: Option<&TypeExpr>,
        prefix: usize,
    ) -> TypeExpr {
        let first = self.next_binding_id;
        let outer_block = std::mem::replace(&mut self.block_from, first);
        self.block_depth += 1;
        // Replay binding identities and borrow facts at their current spans.
        // Only identical, explicitly typed immutable scalar lets reach here.
        for stmt in &blk.stmts[..prefix] {
            let Stmt::Let {
                name,
                ty: Some(ty),
                value,
                span,
                mutable: false,
            } = stmt
            else {
                unreachable!("invalid scalar prefix");
            };
            let vi = self.new_var(ty.clone(), false, false, true);
            self.note_value(&vi, value, Gets::Value, f, env);
            self.bind(env, name, vi, f, *span);
        }
        let changes_before = self.changes_before;
        for stmt in &blk.stmts[prefix..] {
            self.changes_before = self.changes.len();
            self.check_stmt(stmt, f, active_tier, env);
        }
        self.changes_before = self.changes.len();
        let ty = if let Some(ref tail) = blk.tail {
            let ty = self.check_expr(tail, f, active_tier, env, expected_tail, false);
            self.note_tail(tail, self.is_borrowed(tail, env), first, env);
            ty
        } else {
            TypeExpr::Unit
        };
        self.changes_before = changes_before;
        self.block_from = outer_block;
        self.block_depth -= 1;
        self.moves.loans.end(&|var| var >= first);
        ty
    }

    fn check_effect_and_tier_for_table(
        &mut self,
        table: &str,
        f: &FnDef,
        active_tier: Tier,
        span: Span,
    ) {
        self.require_effect(table, f, span);
        if let Some(tdef) = self.tables.get(table).cloned()
            && active_tier == Tier::Client
            && tdef.tier == Tier::Server
        {
            self.error(
                "TIER_BOUNDARY_VIOLATION",
                &f.name,
                span,
                format!(
                    "@client code cannot directly access @server table '{}'",
                    table
                ),
                vec![format!(
                    "access '{}' inside an explicit `@server {{ ... }}` RPC boundary",
                    table
                )],
            );
        }
    }

    fn lookup_table_field(&mut self, table: &str, field: &str, sym: &str, span: Span) -> TypeExpr {
        if let Some(tdef) = self.tables.get(table) {
            if let Some(fd) = tdef.fields.iter().find(|x| x.name == field) {
                return fd.ty.clone();
            }
            self.error(
                "UNKNOWN_FIELD",
                sym,
                span,
                format!("table '{}' has no column '{}'", table, field),
                vec![],
            );
        } else {
            self.error(
                "UNKNOWN_TABLE",
                sym,
                span,
                format!("undefined table '{}'", table),
                vec![],
            );
        }
        TypeExpr::Unit
    }

    fn lookup_field_type(
        &mut self,
        base: &TypeExpr,
        field: &str,
        sym: &str,
        caller_origin: &Option<String>,
        span: Span,
    ) -> TypeExpr {
        let base = self.resolve_alias(base).clone();
        match &base {
            TypeExpr::Tainted(clean) => {
                let field = self.lookup_field_type(clean, field, sym, caller_origin, span);
                self.types.part_of(&base, field)
            }
            TypeExpr::Named(name) => {
                if let Some(s) = self.structs.get(name).cloned()
                    && let Some(fd) = s.fields.iter().find(|x| x.name == field)
                {
                    if fd.is_priv && !Self::same_module(caller_origin, &s.origin_module) {
                        self.error(
                                "PRIVATE_FIELD_ACCESS",
                                sym,
                                span,
                                format!(
                                    "cannot access private field '{}.{}' outside its defining module",
                                    name, field
                                ),
                                vec![format!(
                                    "use public methods on '{}' instead of accessing private field '{}'",
                                    name, field
                                )],
                            );
                    }
                    return fd.ty.clone();
                }
                if let Some(t) = self.tables.get(name)
                    && let Some(fd) = t.fields.iter().find(|x| x.name == field)
                {
                    return fd.ty.clone();
                }
                self.error(
                    "UNKNOWN_FIELD",
                    sym,
                    span,
                    format!("type '{}' has no field '{}'", name, field),
                    vec![],
                );
                TypeExpr::Unit
            }
            TypeExpr::Typestate(ts, variant) => {
                if let Some(tdef) = self.typestates.get(ts)
                    && let Some(v) = tdef.variants.iter().find(|x| &x.name == variant)
                    && let Some(fd) = v.fields.iter().find(|x| x.name == field)
                {
                    return fd.ty.clone();
                }
                self.error(
                    "UNKNOWN_FIELD",
                    sym,
                    span,
                    format!("typestate '{}<{}>' has no field '{}'", ts, variant, field),
                    vec![],
                );
                TypeExpr::Unit
            }
            _ => {
                self.error(
                    "UNKNOWN_FIELD",
                    sym,
                    span,
                    format!("cannot access field '{}' on type {}", field, base.display()),
                    vec![],
                );
                TypeExpr::Unit
            }
        }
    }

    pub(super) fn resolve_alias<'a>(&'a self, mut ty: &'a TypeExpr) -> &'a TypeExpr {
        for _ in 0..32 {
            if let TypeExpr::Named(n) = ty
                && let Some(td) = self.type_aliases.get(n)
            {
                ty = &td.base_ty;
                continue;
            }
            break;
        }
        ty
    }

    fn type_assignable(&self, got: &TypeExpr, expected: &TypeExpr) -> bool {
        let got = self.resolve_alias(got);
        let expected = self.resolve_alias(expected);
        if got == expected {
            return true;
        }
        if let TypeExpr::Union(alts) = expected {
            return alts.iter().any(|a| self.type_assignable(got, a));
        }
        // Information-flow lattice widening: clean `T` may flow into `Tainted<T>` (never the reverse,
        // and never dropping `Secret`), allowing pure-Axiom parsers to mark outputs as `Tainted<T>`.
        if let TypeExpr::Tainted(inner) = expected
            && !matches!(got, TypeExpr::Secret(_, _) | TypeExpr::Tainted(_))
        {
            return self.type_assignable(got, inner);
        }
        // Non-linear `enum` variants assign cleanly to the enum type `Named(E)`!
        if let (TypeExpr::Typestate(ename, _), TypeExpr::Named(target)) = (got, expected)
            && ename == target
            && let Some(ts) = self.typestates.get(ename)
            && !ts.is_linear
        {
            return true;
        }
        // Allow numeric literal flexibility between u64 and i64 only if not secret/tainted
        matches!((got, expected), (TypeExpr::U64, TypeExpr::I64))
    }
}

pub fn parse_channel_elem_ty(name: &str) -> Option<TypeExpr> {
    if name == "Channel" {
        return Some(TypeExpr::U64);
    }
    let elem = name.strip_prefix("Channel<")?.strip_suffix('>')?;
    Some(TypeExpr::parse(elem))
}

pub fn parse_map_kv_tys(name: &str) -> Option<(TypeExpr, TypeExpr)> {
    if name == "Map" {
        return Some((TypeExpr::U64, TypeExpr::U64));
    }
    if name == "StrMap" {
        return Some((TypeExpr::Str, TypeExpr::U64));
    }
    let args = name.strip_prefix("Map<")?.strip_suffix('>')?;
    match split_top_level(args, ',')[..] {
        [key, value] => Some((TypeExpr::parse(key), TypeExpr::parse(value))),
        _ => None,
    }
}

/// Element types whose destructors may contribute effects at container teardown.
pub(crate) fn parse_dropped_elem_ty(name: &str) -> Option<TypeExpr> {
    match parse_map_kv_tys(name) {
        Some((_, value)) => Some(value),
        None => parse_channel_elem_ty(name).or_else(|| crate::verify::expr_ty::vec_elem_ty(name)),
    }
}

impl Checker<'_> {
    pub(super) fn check_http_handler_arg(
        &mut self,
        arg: &CallArg,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        match &arg.expr {
            Expr::Var(hname, hspan) => {
                if let Some(v) = env.get(hname) {
                    if v.ty == TypeExpr::Named("HttpHandler".into()) {
                        return;
                    }
                    self.error(
                        "ROUTE_FN_INVALID_HANDLER",
                        &f.name,
                        *hspan,
                        format!(
                            "HttpRouter.route_fn argument '{}' refers to local variable of type {}, not an HttpHandler function",
                            hname,
                            v.ty.display()
                        ),
                        vec!["rename the local variable or pass a top-level `fn(param: str, body: str) -> str`".into()],
                    );
                    return;
                }
                if let Some(hf) = self.fns.get(hname).copied() {
                    if hf.is_priv && !Self::same_module(&f.origin_module, &hf.origin_module) {
                        self.error(
                            "PRIVATE_SYMBOL_ACCESS",
                            &f.name,
                            *hspan,
                            format!(
                                "cannot use private handler '{}' outside its defining module",
                                hname
                            ),
                            vec![format!("mark `fn {}` as `pub`", hname)],
                        );
                    }
                    let sig_ok = hf.params.len() == 2
                        && hf.params[0].mode == ParamMode::Read
                        && hf.params[0].ty == TypeExpr::Str
                        && hf.params[1].mode == ParamMode::Read
                        && hf.params[1].ty == TypeExpr::Str
                        && hf.ret_ty == TypeExpr::Str;
                    // The handler runs after this, for a request.
                    for effect in &hf.uses {
                        self.require_call_effect(hname, effect, f, *hspan);
                    }
                    if !sig_ok {
                        self.error(
                            "ROUTE_FN_SIGNATURE_MISMATCH",
                            &f.name,
                            *hspan,
                            format!(
                                "HttpRouter.route_fn handler '{}' must have signature fn(param: str, body: str) -> str",
                                hname
                            ),
                            vec![format!(
                                "declare `fn {}(param: str, body: str) -> str`",
                                hname
                            )],
                        );
                    }
                } else {
                    self.error(
                        "ROUTE_FN_UNKNOWN_HANDLER",
                        &f.name,
                        *hspan,
                        format!(
                            "HttpRouter.route_fn handler '{}' is not a defined function",
                            hname
                        ),
                        vec![],
                    );
                }
            }
            other_expr => {
                self.error(
                    "ROUTE_FN_INVALID_HANDLER",
                    &f.name,
                    other_expr.span(),
                    "HttpRouter.route_fn 3rd argument must be a function name".into(),
                    vec![],
                );
            }
        }
    }

    fn custom_drop(&self, ty: &TypeExpr) -> Option<&FnDef> {
        let mut inner = self.resolve_alias(ty);
        while let TypeExpr::Secret(_, t) | TypeExpr::Tainted(t) = inner {
            inner = self.resolve_alias(t);
        }
        if let TypeExpr::Named(name) = inner
            && self.impl_traits.contains(&(name.clone(), "Drop".into()))
        {
            return self.impl_methods.get(&(name.clone(), "drop".into()));
        }
        None
    }

    fn repr_problem(&self, st: &StructDef, seen: &mut BTreeSet<String>) -> Option<(Span, String)> {
        if !seen.insert(st.name.clone()) {
            return None;
        }
        if st.fields.is_empty() {
            return Some((
                st.span,
                format!("repr requires nonempty struct `{}`", st.name),
            ));
        }
        for field in &st.fields {
            match self.resolve_alias(&field.ty) {
                TypeExpr::Bool | TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 => (),
                TypeExpr::Named(name) if name == "Ptr" => (),
                TypeExpr::Named(name) if self.structs.contains_key(name) => {
                    if let Some(problem) = self.repr_problem(&self.structs[name], seen) {
                        return Some(problem);
                    }
                }
                ty => {
                    return Some((
                        field.span,
                        format!(
                            "unsupported repr field `{}.{}` of type `{}`",
                            st.name,
                            field.name,
                            ty.display()
                        ),
                    ));
                }
            }
        }
        None
    }

    fn struct_has_cycle(&self, name: &str, visiting: &mut BTreeSet<String>) -> bool {
        if !visiting.insert(name.to_string()) {
            return true;
        }
        let has_cycle = self.structs.get(name).is_some_and(|st| {
            st.fields.iter().any(|f| {
                let mut inner = self.resolve_alias(&f.ty);
                while let TypeExpr::Secret(_, t) | TypeExpr::Tainted(t) = inner {
                    inner = self.resolve_alias(t);
                }
                matches!(inner, TypeExpr::Named(n) if self.structs.contains_key(n) && self.struct_has_cycle(n, visiting))
            })
        });
        visiting.remove(name);
        has_cycle
    }

    fn struct_needs_drop(&self, name: &str, visiting: &mut BTreeSet<String>) -> bool {
        if !visiting.insert(name.to_string()) {
            return false;
        }
        let needs = self
            .impl_traits
            .contains(&(name.to_string(), "Drop".into()))
            || self.structs.get(name).is_some_and(|st| {
                st.fields
                    .iter()
                    .any(|f| self.type_needs_drop_visiting(&f.ty, visiting))
            });
        visiting.remove(name);
        needs
    }

    fn enum_needs_drop(&self, name: &str, visiting: &mut BTreeSet<String>) -> bool {
        if !visiting.insert(format!("E:{name}")) {
            return false;
        }
        let needs = self.typestates.get(name).is_some_and(|ts| {
            ts.variants.iter().any(|v| {
                v.fields
                    .iter()
                    .any(|f| self.type_needs_drop_visiting(&f.ty, visiting))
            })
        });
        visiting.remove(&format!("E:{name}"));
        needs
    }

    fn type_needs_drop_visiting(&self, ty: &TypeExpr, visiting: &mut BTreeSet<String>) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.type_needs_drop_visiting(inner, visiting)
            }
            TypeExpr::Named(n) if self.structs.contains_key(n) => {
                self.struct_needs_drop(n, visiting)
            }
            TypeExpr::Named(n) if self.typestates.contains_key(n) => {
                self.enum_needs_drop(n, visiting)
            }
            TypeExpr::Typestate(n, _) if self.typestates.contains_key(n) => {
                self.enum_needs_drop(n, visiting)
            }
            TypeExpr::Named(n) => {
                self.impl_traits.contains(&(n.clone(), "Drop".into()))
                    || crate::opt::drop_pass::is_container(n)
            }
            _ => false,
        }
    }

    /// True if `ty` is a struct or enum with an explicit `Drop` impl or transitively owns
    /// any `Drop` / heap-handle field (requiring value-level ownership discipline).
    pub(super) fn type_needs_drop(&self, ty: &TypeExpr) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.type_needs_drop(inner),
            TypeExpr::Named(n) if self.structs.contains_key(n) => {
                let mut visiting = BTreeSet::new();
                self.struct_needs_drop(n, &mut visiting)
            }
            TypeExpr::Named(n) if self.typestates.contains_key(n) => {
                let mut visiting = BTreeSet::new();
                self.enum_needs_drop(n, &mut visiting)
            }
            TypeExpr::Typestate(n, _) if self.typestates.contains_key(n) => {
                let mut visiting = BTreeSet::new();
                self.enum_needs_drop(n, &mut visiting)
            }
            other => self.custom_drop(other).is_some(),
        }
    }

    fn collect_drop_effects(
        &self,
        ty: &TypeExpr,
        out: &mut BTreeSet<String>,
        visiting: &mut BTreeSet<String>,
    ) {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.collect_drop_effects(inner, out, visiting);
            }
            resolved @ TypeExpr::Named(name) => {
                if !visiting.insert(name.clone()) {
                    return;
                }
                if let Some(drop) = self.custom_drop(resolved) {
                    for effect in &drop.uses {
                        out.insert(effect.clone());
                    }
                }
                if let Some(elem) = parse_dropped_elem_ty(name) {
                    self.collect_drop_effects(&elem, out, visiting);
                }
                if let Some(st) = self.structs.get(name) {
                    for field in &st.fields {
                        self.collect_drop_effects(&field.ty, out, visiting);
                    }
                }
                if let Some(ts) = self.typestates.get(name) {
                    for v in &ts.variants {
                        for field in &v.fields {
                            self.collect_drop_effects(&field.ty, out, visiting);
                        }
                    }
                }
                visiting.remove(name);
            }
            TypeExpr::Typestate(name, _) => {
                if !visiting.insert(name.clone()) {
                    return;
                }
                if let Some(ts) = self.typestates.get(name) {
                    for v in &ts.variants {
                        for field in &v.fields {
                            self.collect_drop_effects(&field.ty, out, visiting);
                        }
                    }
                }
                visiting.remove(name);
            }
            _ => {}
        }
    }

    fn require_drop_effects(&mut self, ty: &TypeExpr, f: &FnDef, span: Span) {
        let mut effects = BTreeSet::new();
        let mut visiting = BTreeSet::new();
        self.collect_drop_effects(ty, &mut effects, &mut visiting);
        if self.in_contract && !effects.is_empty() {
            self.contract_effect(
                &format!("drops a value of type `{}` with effects", ty.display()),
                f,
                span,
            );
        }
        let facts = self.facts_of_signature(&effects);
        self.note_facts(&facts, span);
        for effect in effects {
            self.require_effect(&effect, f, span);
        }
    }

    fn is_non_channel_owned_handle_ty(&self, ty: &TypeExpr) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.is_non_channel_owned_handle_ty(inner)
            }
            TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some() => false,
            other => self.is_owned_heap_handle_ty(other),
        }
    }

    fn is_owned_heap_handle_ty(&self, ty: &TypeExpr) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.is_owned_heap_handle_ty(inner)
            }
            resolved @ TypeExpr::Named(n) => {
                crate::opt::drop_pass::is_container(n) || self.type_needs_drop(resolved)
            }
            resolved @ TypeExpr::Typestate(_, _) => self.type_needs_drop(resolved),
            TypeExpr::Union(alts) => alts.iter().any(|alt| self.is_owned_heap_handle_ty(alt)),
            _ => false,
        }
    }
}

/// Whether every path through `b` leaves the function or stays in a loop without an end.
fn never_reaches_end(b: &Block) -> bool {
    block_always_terminates(b)
        || b.stmts.iter().any(|s| match s {
            Stmt::If {
                then_blk,
                else_blk: Some(else_blk),
                ..
            } => never_reaches_end(then_blk) && never_reaches_end(else_blk),
            Stmt::While {
                cond: Expr::BoolLit(true, _),
                body,
                ..
            } => !breaks_loop(body),
            Stmt::Arena { body, .. } => never_reaches_end(body),
            _ => false,
        })
}

/// Whether `body` has a `break` for the loop that it is the body of.
fn breaks_loop(body: &Block) -> bool {
    body.stmts.iter().any(|s| match s {
        Stmt::Break(_) => true,
        Stmt::If {
            then_blk, else_blk, ..
        } => breaks_loop(then_blk) || else_blk.as_ref().is_some_and(breaks_loop),
        Stmt::Arena { body, .. } => breaks_loop(body),
        _ => false,
    })
}

fn expr_root_var(e: &Expr) -> Option<String> {
    match Checker::peel_transparent_expr(e) {
        Expr::Var(n, _) => Some(n.clone()),
        Expr::FieldAccess { expr, .. } => expr_root_var(expr),
        _ => None,
    }
}

/// Derive machine-executable `AutoPatch` instructions directly from Tier 0 diagnostics
/// so AI coding agents (and `apply_diagnostic_patches`) can repair code in 1 deterministic round.
fn derive_auto_patches(
    code: &str,
    sym: &str,
    line: usize,
    msg: &str,
    suggestions: &[String],
) -> Vec<AutoPatch> {
    let mut out = Vec::new();
    match code {
        "CONCURRENT_SEND_REQUIRES_TAKE" => {
            if let Some(sug) = suggestions.first()
                && let Some(pos) = sug.find(".send(take ")
            {
                let ch = &sug[..pos];
                let var = sug[pos + ".send(take ".len()..].trim_end_matches(')');
                out.push(AutoPatch {
                    op: "replace_in_line".into(),
                    fn_name: sym.into(),
                    line,
                    find: format!("{}.send({})", ch, var),
                    replace: sug.clone(),
                    description: format!(
                        "transfer ownership of '{}' into channel '{}' with `take`",
                        var, ch
                    ),
                });
            }
        }
        "IMMUTABLE_MUTATION" | "MVS_IMMUTABLE_WRITE" => {
            let mut handled = false;
            for sug in suggestions {
                if let Some(idx) = sug.find("change parameter signature to `mut ") {
                    let rest = &sug[idx + "change parameter signature to `mut ".len()..];
                    if let Some(end) = rest.find('`') {
                        let inner = &rest[..end];
                        out.push(AutoPatch {
                            op: "replace_in_fn_sig".into(),
                            fn_name: sym.into(),
                            line,
                            find: inner.to_string(),
                            replace: format!("mut {}", inner),
                            description: format!("mark parameter `{}` mutable", inner),
                        });
                        handled = true;
                        break;
                    }
                }
                if let Some(idx) = sug.find("let mut ") {
                    let rest = &sug[idx + "let mut ".len()..];
                    let var: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !var.is_empty() {
                        out.push(AutoPatch {
                            op: "replace_in_fn".into(),
                            fn_name: sym.into(),
                            line,
                            find: format!("let {}", var),
                            replace: format!("let mut {}", var),
                            description: format!(
                                "make binding `{}` mutable (`let mut {}`)",
                                var, var
                            ),
                        });
                        handled = true;
                        break;
                    }
                }
            }
            if !handled && let Some(var) = extract_single_quoted(msg) {
                out.push(AutoPatch {
                    op: "replace_in_fn".into(),
                    fn_name: sym.into(),
                    line,
                    find: format!("let {}", var),
                    replace: format!("let mut {}", var),
                    description: format!("make binding `{}` mutable", var),
                });
            }
        }
        "MVS_BORROW_ESCAPE_RETURN" | "MVS_MOVE_FROM_BORROW" => {
            for sug in suggestions {
                if let Some(idx) = sug.find("`take ") {
                    let rest = &sug[idx + "`take ".len()..];
                    if let Some(end) = rest.find('`') {
                        let inner = &rest[..end];
                        out.push(AutoPatch {
                            op: "replace_in_fn_sig".into(),
                            fn_name: sym.into(),
                            line,
                            find: inner.to_string(),
                            replace: format!("take {}", inner),
                            description: format!(
                                "transfer ownership in signature (`take {}`)",
                                inner
                            ),
                        });
                        break;
                    }
                }
            }
        }
        "MVS_MISSING_MUT" => {
            for sug in suggestions {
                if let Some(idx) = sug.find("`mut ") {
                    let rest = &sug[idx + "`mut ".len()..];
                    if let Some(end) = rest.find('`') {
                        let expr = &rest[..end];
                        out.push(AutoPatch {
                            op: "replace_in_line".into(),
                            fn_name: sym.into(),
                            line,
                            find: expr.to_string(),
                            replace: format!("mut {}", expr),
                            description: format!("pass `{}` explicitly as `mut {}`", expr, expr),
                        });
                        break;
                    }
                }
            }
        }
        "UNSUPPORTED_MAP_KEY" => {
            let constructor = suggestions.first().and_then(|s| s.strip_prefix("write `"));
            if let Some(constructor) = constructor.and_then(|s| s.strip_suffix('`')) {
                out.push(AutoPatch {
                    op: "replace_in_line".into(),
                    fn_name: sym.into(),
                    line,
                    find: "Map.new()".into(),
                    replace: constructor.into(),
                    description: format!("make the map with `{constructor}`"),
                });
            }
        }
        "AFFINE_MISSING_TAKE" => {
            for sug in suggestions {
                if let Some(idx) = sug.find("`take ") {
                    let rest = &sug[idx + "`take ".len()..];
                    if let Some(end) = rest.find('`') {
                        let expr = &rest[..end];
                        out.push(AutoPatch {
                            op: "replace_in_line".into(),
                            fn_name: sym.into(),
                            line,
                            find: expr.to_string(),
                            replace: format!("take {}", expr),
                            description: format!("pass `{}` explicitly as `take {}`", expr, expr),
                        });
                        break;
                    }
                }
            }
        }
        "UNDECLARED_EFFECT" => {
            if let Some(idx) = msg.find("requires effect '") {
                let rest = &msg[idx + "requires effect '".len()..];
                if let Some(end) = rest.find('\'') {
                    let eff = &rest[..end];
                    out.push(AutoPatch {
                        op: "insert_effect".into(),
                        fn_name: sym.into(),
                        line,
                        find: String::new(),
                        replace: eff.to_string(),
                        description: format!("declare `uses {{ {} }}` on `{}`", eff, sym),
                    });
                }
            }
        }
        _ => {}
    }
    out
}

fn extract_single_quoted(s: &str) -> Option<&str> {
    let start = s.find('\'')?;
    let rest = &s[start + 1..];
    let end = rest.find('\'')?;
    let token = &rest[..end];
    if !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Some(token)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
