mod concurrency;
mod expressions;
mod statements;

use crate::ast::*;
use crate::fmt;
use std::collections::{BTreeMap, BTreeSet};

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
}

impl CheckResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity == "ERROR")
    }
}

#[derive(Debug, Clone)]
struct VarInfo {
    ty: TypeExpr,
    mutable: bool,
    linear: bool,
    owned: bool,
    moved: bool,
    moved_line: Option<usize>,
}

pub fn check_module(m: &Module) -> CheckResult {
    if crate::opt::generic_types::has_generic_adts(m) {
        let mut mono_mod = m.clone();
        let bound_obligations =
            crate::opt::mono::monomorphize_generic_fns_with_bounds(&mut mono_mod);
        crate::opt::generic_types::monomorphize_generic_types(&mut mono_mod);
        let mut res = check_module(&mono_mod);
        // Verify all trait-bound obligations recorded before monomorphization against concrete impls!
        let mut concrete_impls: BTreeSet<(String, String)> = BTreeSet::new();
        for it in &mono_mod.items {
            if let Item::Impl(im) = it {
                if !im.trait_name.is_empty() {
                    concrete_impls.insert((im.target_ty.clone(), im.trait_name.clone()));
                }
            }
        }
        for ob in bound_obligations {
            let mut ty_copy = ob.concrete_ty.clone();
            let raw_name = ty_copy.display();
            let mangled_name = if let Some((b, args)) =
                crate::opt::generic_types::parse_generic_inst_str(&raw_name)
            {
                let parts: Vec<String> = args
                    .iter()
                    .map(|a| {
                        a.display()
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || c == '_' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect::<String>()
                    })
                    .collect();
                format!("{}__{}", b, parts.join("__"))
            } else {
                let _ = &mut ty_copy;
                raw_name.clone()
            };
            if !concrete_impls.contains(&(raw_name.clone(), ob.required_trait.clone()))
                && !concrete_impls.contains(&(mangled_name, ob.required_trait.clone()))
            {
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
    let mut structs: BTreeMap<String, StructDef> = BTreeMap::new();
    let mut tables: BTreeMap<String, TableDef> = BTreeMap::new();
    let mut typestates: BTreeMap<String, TypestateDef> = BTreeMap::new();
    let mut effects: BTreeMap<String, EffectDef> = BTreeMap::new();
    let mut fns: BTreeMap<String, FnDef> = BTreeMap::new();
    let mut extern_fns: BTreeMap<String, ExternFnDef> = BTreeMap::new();
    let mut type_aliases: BTreeMap<String, RefinementTypeDef> = BTreeMap::new();
    let mut traits: BTreeMap<String, TraitDef> = BTreeMap::new();
    let mut impl_methods: BTreeMap<(String, String), FnDef> = BTreeMap::new();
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
                fns.insert(f.name.clone(), f.clone());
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
                    impl_methods.insert((im.target_ty.clone(), mf.name.clone()), mf.clone());
                }
            }
            Item::Test(_) => {}
        }
    }

    let mut drop_targets = BTreeSet::new();
    let mut checker = Checker {
        structs,
        tables,
        typestates,
        effects,
        fns,
        extern_fns,
        type_aliases,
        traits,
        impl_methods,
        impl_traits,
        handled_effects: Vec::new(),
        active_type_params: BTreeSet::new(),
        active_type_bounds: BTreeMap::new(),
        arena_depth: 0,
        arena_vars: BTreeMap::new(),
        diagnostics: Vec::new(),
        holes: Vec::new(),
        hole_counter: 0,
    };

    for vv in &m.visibility_violations {
        checker.diagnostics.push(Diagnostic {
            code: "PRIVATE_SYMBOL_ACCESS".into(),
            severity: "ERROR".into(),
            symbol: vv.symbol.clone(),
            line: vv.span.line,
            col: vv.span.col,
            message: format!(
                "cannot access private symbol '{}::{}' from module '{}'",
                vv.target_module, vv.symbol, vv.caller_module
            ),
            suggestions: vec![format!(
                "mark `{}` as `pub` in module `{}`",
                vv.symbol, vv.target_module
            )],
            auto_patches: vec![AutoPatch {
                op: "replace_in_fn_sig".into(),
                fn_name: vv.symbol.clone(),
                line: vv.span.line,
                find: format!("fn {}", vv.symbol),
                replace: format!("pub fn {}", vv.symbol),
                description: format!(
                    "export `{}` publicly as `pub fn {}` in module `{}`",
                    vv.symbol, vv.symbol, vv.target_module
                ),
            }],
        });
    }

    for item in &m.items {
        match item {
            Item::Fn(f) => checker.check_fn(f),
            Item::ExternFn(ef) if matches!(ef.name.as_str(), "malloc" | "free") => {
                let ptr = TypeExpr::Named("Ptr".into());
                let (arg, ret) = if ef.name == "malloc" {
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
                            ef.name,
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
                for field in &st.fields {
                    if checker.custom_drop(&field.ty).is_some() {
                        checker.error(
                            "DROP_FIELD",
                            &st.name,
                            field.span,
                            format!(
                                "field '{}' requires nested Drop cleanup, which is unsupported",
                                field.name
                            ),
                            vec!["keep the owner in a local binding and pass it via take".into()],
                        );
                    }
                }
            }
            Item::Impl(im) => {
                if im.trait_name == "Drop" {
                    let valid = matches!(im.methods.as_slice(), [method]
                        if method.name == "drop" && method.ret_ty == TypeExpr::Unit &&
                        matches!(method.params.as_slice(), [p] if p.name == "self" &&
                          p.mode == ParamMode::Read && p.ty == TypeExpr::Named(im.target_ty.clone())));
                    if !valid
                        || !checker.structs.contains_key(&im.target_ty)
                        || !drop_targets.insert(im.target_ty.clone())
                    {
                        checker.error(
                            "INVALID_DROP_IMPL",
                            &im.target_ty,
                            im.span,
                            "Drop requires a unique impl for a struct with fn drop(self) -> unit"
                                .into(),
                            vec![],
                        );
                    }
                } else if !im.trait_name.is_empty() && im.trait_name != im.target_ty {
                    let tname = &im.trait_name;
                    if let Some(tr) = checker.traits.get(tname).cloned() {
                        for req_m in &tr.methods {
                            if !im.methods.iter().any(|m| m.name == req_m.name) {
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
                for mf in &im.methods {
                    checker.check_fn(mf);
                }
            }
            Item::Test(t) => {
                let synth = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    name: format!("test::{}", t.name),
                    type_params: Vec::new(),
                    type_bounds: Vec::new(),
                    params: Vec::new(),
                    ret_ty: TypeExpr::Unit,
                    uses: {
                        let mut u = vec![
                            "Console".into(),
                            "Clock".into(),
                            "Rand".into(),
                            "AuditLog".into(),
                            "Io".into(),
                            "Out".into(),
                            "Gpu".into(),
                            "Net".into(),
                            "Fs".into(),
                        ];
                        u.extend(checker.tables.keys().cloned());
                        u
                    },
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: t.body.clone(),
                    span: t.span,
                };
                checker.check_fn(&synth);
            }
            _ => {}
        }
    }

    CheckResult {
        diagnostics: checker.diagnostics,
        holes: checker.holes,
    }
}

struct Checker {
    structs: BTreeMap<String, StructDef>,
    tables: BTreeMap<String, TableDef>,
    typestates: BTreeMap<String, TypestateDef>,
    effects: BTreeMap<String, EffectDef>,
    fns: BTreeMap<String, FnDef>,
    extern_fns: BTreeMap<String, ExternFnDef>,
    type_aliases: BTreeMap<String, RefinementTypeDef>,
    traits: BTreeMap<String, TraitDef>,
    impl_methods: BTreeMap<(String, String), FnDef>,
    impl_traits: BTreeSet<(String, String)>,
    handled_effects: Vec<String>,
    active_type_params: BTreeSet<String>,
    active_type_bounds: BTreeMap<String, Vec<String>>,
    arena_depth: usize,
    arena_vars: BTreeMap<String, usize>,
    diagnostics: Vec<Diagnostic>,
    holes: Vec<TypedHoleInfo>,
    hole_counter: usize,
}

impl Checker {
    fn is_linear_type(&self, ty: &TypeExpr) -> bool {
        match ty {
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
        let auto_patches = derive_auto_patches(code, sym, span.line, &msg, &suggestions);
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            severity: "ERROR".into(),
            symbol: sym.into(),
            line: span.line,
            col: span.col,
            message: msg,
            suggestions,
            auto_patches,
        });
    }

    fn check_fn(&mut self, f: &FnDef) {
        // Check each returned owner for borrow escape on the same edges used by cleanup.
        let mut normalized;
        let f = if self.custom_drop(&f.ret_ty).is_some() {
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
        self.active_type_params = f.type_params.iter().cloned().collect();
        self.active_type_bounds.clear();
        for (tp, tr) in &f.type_bounds {
            self.active_type_bounds
                .entry(tp.clone())
                .or_default()
                .push(tr.clone());
        }
        let mut env: BTreeMap<String, VarInfo> = BTreeMap::new();
        for p in &f.params {
            let linear = p.mode == ParamMode::Take || self.is_linear_type(&p.ty);
            if p.mode == ParamMode::Take {
                self.require_drop_effects(&p.ty, f, p.span);
            }
            let owned = p.mode == ParamMode::Take || !self.is_owned_heap_handle_ty(&p.ty);
            env.insert(
                p.name.clone(),
                VarInfo {
                    ty: p.ty.clone(),
                    mutable: p.mode == ParamMode::Mut || p.mode == ParamMode::Take,
                    linear,
                    owned,
                    moved: false,
                    moved_line: None,
                },
            );
        }

        // Typecheck requires clauses (read-only)
        for req in &f.requires {
            let rty = self.check_expr(
                req,
                f,
                f.tier,
                &mut env.clone(),
                Some(&TypeExpr::Bool),
                true,
            );
            if rty != TypeExpr::Bool {
                self.error(
                    "CONTRACT_NOT_BOOL",
                    &f.name,
                    req.span(),
                    format!(
                        "requires clause must evaluate to bool, found {}",
                        rty.display()
                    ),
                    vec!["ensure each requires condition is a boolean predicate".into()],
                );
            }
        }

        // Typecheck ensures clauses
        let mut ens_env = env.clone();
        if let Some(ref bind) = f.ensures_bind {
            ens_env.insert(
                bind.clone(),
                VarInfo {
                    ty: f.ret_ty.clone(),
                    mutable: false,
                    linear: false,
                    owned: true,
                    moved: false,
                    moved_line: None,
                },
            );
        }
        for ens in &f.ensures {
            let ety = self.check_expr(
                ens,
                f,
                f.tier,
                &mut ens_env.clone(),
                Some(&TypeExpr::Bool),
                true,
            );
            if ety != TypeExpr::Bool {
                self.error(
                    "CONTRACT_NOT_BOOL",
                    &f.name,
                    ens.span(),
                    format!(
                        "ensures clause must evaluate to bool, found {}",
                        ety.display()
                    ),
                    vec!["ensure each ensures condition is a boolean predicate".into()],
                );
            }
        }

        // Check body
        let body_ty = self.check_block(&f.body, f, f.tier, &mut env, Some(&f.ret_ty));
        if let Some(ref tail) = f.body.tail {
            if let Expr::Var(vn, vspan) = tail.as_ref() {
                if let Some(vinfo) = env.get(vn) {
                    if !vinfo.owned && self.is_owned_heap_handle_ty(&vinfo.ty) {
                        self.error(
                            "MVS_BORROW_ESCAPE_RETURN",
                            &f.name,
                            *vspan,
                            format!(
                                "cannot return borrowed handle '{}' ({}) from '{}'; ownership must be transferred via `take`",
                                vn,
                                vinfo.ty.display(),
                                f.name
                            ),
                            vec![format!(
                                "change parameter signature to `take {}: {}`",
                                vn,
                                vinfo.ty.display()
                            )],
                        );
                    }
                }
            }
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
                vec![format!(
                    "return a value compatible with {}",
                    f.ret_ty.display()
                )],
            );
        }

        // Check that all linear typestate `take` params were consumed!
        // Note: if function ends with a return on every path, or moves them, they are consumed.
        for p in &f.params {
            if p.mode == ParamMode::Take && p.ty.is_typestate() {
                if let Some(info) = env.get(&p.name) {
                    if !info.moved && !block_always_terminates(&f.body) {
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
        }
    }

    // A conditional transfer needs an explicit exit until cleanup can carry
    // a live flag for an outer owner across a control-flow join.
    fn check_branch_moves(
        &mut self,
        block: &Block,
        f: &FnDef,
        before: &BTreeMap<String, VarInfo>,
        after: &BTreeMap<String, VarInfo>,
    ) {
        if block_always_terminates(block) {
            return;
        }
        for (name, owner) in before {
            if !owner.moved
                && after.get(name).is_some_and(|x| x.moved)
                && self.custom_drop(&owner.ty).is_some()
            {
                self.error(
                    "DROP_CONDITIONAL_MOVE",
                    &f.name,
                    block.span,
                    format!(
                        "branch transfers Drop owner '{name}' and continues outside the branch"
                    ),
                    vec!["return from the branch that transfers ownership".into()],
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
        for stmt in &blk.stmts {
            self.check_stmt(stmt, f, active_tier, env);
        }
        if let Some(ref tail) = blk.tail {
            self.check_expr(tail, f, active_tier, env, expected_tail, false)
        } else {
            TypeExpr::Unit
        }
    }

    fn expr_arena_depth(&self, e: &Expr) -> usize {
        match e {
            Expr::Var(n, _) => self.arena_vars.get(n).copied().unwrap_or(0),
            Expr::FormatStr { .. } | Expr::VecLit { .. } => self.arena_depth,
            Expr::MethodCall {
                receiver, method, ..
            } => {
                if matches!(receiver.as_str(), "Vec" | "Map" | "StrMap" | "Tensor")
                    || crate::stdlib::Resource::constructor(receiver, method).is_some()
                    || (receiver == "Str" && method == "concat")
                {
                    self.arena_depth
                } else {
                    self.arena_vars.get(receiver).copied().unwrap_or(0)
                }
            }
            Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Try { expr, .. } => self.expr_arena_depth(expr),
            _ => 0,
        }
    }

    fn require_effect(&mut self, eff: &str, f: &FnDef, span: Span) {
        if !f.uses.iter().any(|u| u == eff) && !self.handled_effects.iter().any(|h| h == eff) {
            self.error(
                "UNDECLARED_EFFECT",
                &f.name,
                span,
                format!(
                    "function '{}' uses capability '{}' which is not declared in `uses {{ ... }}`",
                    f.name, eff
                ),
                vec![format!(
                    "add `{}` to `uses {{ {} }}` on function '{}'",
                    eff, eff, f.name
                )],
            );
        }
    }

    fn check_effect_and_tier_for_table(
        &mut self,
        table: &str,
        f: &FnDef,
        active_tier: Tier,
        span: Span,
    ) {
        self.require_effect(table, f, span);
        if let Some(tdef) = self.tables.get(table).cloned() {
            if active_tier == Tier::Client && tdef.tier == Tier::Server {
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
        span: Span,
    ) -> TypeExpr {
        match base {
            TypeExpr::Named(name) => {
                if let Some(s) = self.structs.get(name) {
                    if let Some(fd) = s.fields.iter().find(|x| x.name == field) {
                        return fd.ty.clone();
                    }
                }
                if let Some(t) = self.tables.get(name) {
                    if let Some(fd) = t.fields.iter().find(|x| x.name == field) {
                        return fd.ty.clone();
                    }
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
                if let Some(tdef) = self.typestates.get(ts) {
                    if let Some(v) = tdef.variants.iter().find(|x| &x.name == variant) {
                        if let Some(fd) = v.fields.iter().find(|x| x.name == field) {
                            return fd.ty.clone();
                        }
                    }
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

    fn resolve_alias<'a>(&'a self, ty: &'a TypeExpr) -> &'a TypeExpr {
        if let TypeExpr::Named(n) = ty {
            if let Some(td) = self.type_aliases.get(n) {
                return &td.base_ty;
            }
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
        // Non-linear `enum` variants assign cleanly to the enum type `Named(E)`!
        if let (TypeExpr::Typestate(ename, _), TypeExpr::Named(target)) = (got, expected) {
            if ename == target {
                if let Some(ts) = self.typestates.get(ename) {
                    if !ts.is_linear {
                        return true;
                    }
                }
            }
        }
        // Allow numeric literal flexibility between u64 and i64 only if not secret/tainted
        matches!((got, expected), (TypeExpr::U64, TypeExpr::I64))
    }
}

fn parse_type_str_simple(s: &str) -> TypeExpr {
    match s.trim() {
        "u64" => TypeExpr::U64,
        "i64" => TypeExpr::I64,
        "f64" => TypeExpr::F64,
        "bool" => TypeExpr::Bool,
        "str" => TypeExpr::Str,
        "unit" => TypeExpr::Unit,
        other => TypeExpr::Named(other.to_string()),
    }
}

pub(crate) fn parse_channel_elem_ty(name: &str) -> Option<TypeExpr> {
    if name == "Channel" {
        return Some(TypeExpr::U64);
    }
    if name.starts_with("Channel<") && name.ends_with('>') {
        return Some(parse_type_str_simple(&name[8..name.len() - 1]));
    }
    None
}

pub(crate) fn parse_map_kv_tys(name: &str) -> Option<(TypeExpr, TypeExpr)> {
    if name == "Map" {
        return Some((TypeExpr::U64, TypeExpr::U64));
    }
    if name == "StrMap" {
        return Some((TypeExpr::Str, TypeExpr::U64));
    }
    if name.starts_with("Map<") && name.ends_with('>') {
        let inner = &name[4..name.len() - 1];
        let mut depth = 0usize;
        let mut split_at = None;
        for (i, ch) in inner.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    split_at = Some(i);
                    break;
                }
                _ => {}
            }
        }
        if let Some(pos) = split_at {
            let k = parse_type_str_simple(&inner[..pos]);
            let v = parse_type_str_simple(&inner[pos + 1..]);
            return Some((k, v));
        }
    }
    None
}

impl Checker {
    fn custom_drop(&self, ty: &TypeExpr) -> Option<&FnDef> {
        if let TypeExpr::Named(name) = ty {
            if self.impl_traits.contains(&(name.clone(), "Drop".into())) {
                return self.impl_methods.get(&(name.clone(), "drop".into()));
            }
        }
        None
    }

    fn require_drop_effects(&mut self, ty: &TypeExpr, f: &FnDef, span: Span) {
        if let Some(drop) = self.custom_drop(ty) {
            for effect in drop.uses.clone() {
                self.require_effect(&effect, f, span);
            }
        }
    }

    fn is_non_channel_owned_handle_ty(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.is_non_channel_owned_handle_ty(inner)
            }
            TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some() => false,
            _ => self.is_owned_heap_handle_ty(ty),
        }
    }

    fn is_owned_heap_handle_ty(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.is_owned_heap_handle_ty(inner)
            }
            TypeExpr::Named(n) => {
                n.starts_with("Vec<")
                    || n.starts_with("Map<")
                    || n.starts_with("Channel<")
                    || matches!(n.as_str(), "Vec" | "Map" | "StrMap" | "Channel" | "Tensor")
                    || crate::stdlib::Resource::named(n).is_some()
                    || self.custom_drop(ty).is_some()
            }
            _ => false,
        }
    }

    fn is_heap_handle_ty(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Str => true,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.is_heap_handle_ty(inner),
            _ => self.is_owned_heap_handle_ty(ty),
        }
    }
}

fn subst_type_expr(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) => subst.get(n).cloned().unwrap_or_else(|| ty.clone()),
        TypeExpr::Secret(o, inner) => {
            TypeExpr::Secret(o.clone(), Box::new(subst_type_expr(inner, subst)))
        }
        TypeExpr::Tainted(inner) => TypeExpr::Tainted(Box::new(subst_type_expr(inner, subst))),
        TypeExpr::Union(alts) => {
            TypeExpr::Union(alts.iter().map(|a| subst_type_expr(a, subst)).collect())
        }
        other => other.clone(),
    }
}

fn expr_root_var(e: &Expr) -> Option<String> {
    match e {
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
            if let Some(sug) = suggestions.first() {
                if let Some(pos) = sug.find(".send(take ") {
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
            if !handled {
                if let Some(var) = extract_single_quoted(msg) {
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
