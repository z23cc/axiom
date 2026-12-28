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
            Item::Impl(im) => {
                if !im.trait_name.is_empty() && im.trait_name != im.target_ty {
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
            let owned = p.mode == ParamMode::Take || !is_owned_heap_handle_ty(&p.ty);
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
                    if !vinfo.owned && is_owned_heap_handle_ty(&vinfo.ty) {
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

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                span,
            } => {
                let vty = self.check_expr(value, f, active_tier, env, ty.as_ref(), false);
                let final_ty = if let Some(ann) = ty {
                    if !self.type_assignable(&vty, ann) {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "cannot assign {} to '{}' of declared type {}",
                                vty.display(),
                                name,
                                ann.display()
                            ),
                            vec![format!("convert expression to {}", ann.display())],
                        );
                    }
                    ann.clone()
                } else {
                    vty
                };
                let linear = self.is_linear_type(&final_ty);
                if self.arena_depth > 0 && is_heap_handle_ty(&final_ty) {
                    let src_depth = self.expr_arena_depth(value).max(self.arena_depth);
                    self.arena_vars.insert(name.clone(), src_depth);
                }
                env.insert(
                    name.clone(),
                    VarInfo {
                        ty: final_ty,
                        mutable: *mutable,
                        linear,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
            }
            Stmt::Assign {
                target,
                op: _,
                value,
                span,
            } => {
                let target_ty = match target {
                    LValue::Var(name, tspan) => {
                        if let Some(info) = env.get(name).cloned() {
                            if info.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *tspan,
                                    format!("cannot assign to moved variable '{}'", name),
                                    vec![],
                                );
                            }
                            if !info.mutable {
                                self.error(
                                    "MVS_IMMUTABLE_WRITE",
                                    &f.name,
                                    *tspan,
                                    format!(
                                        "cannot mutate immutable binding '{}' (MVS enforces explicit `mut`)",
                                        name
                                    ),
                                    vec![format!("declare parameter as `mut {}` or `let mut {}`", name, name)],
                                );
                            }
                            info.ty
                        } else {
                            self.error(
                                "UNKNOWN_VAR",
                                &f.name,
                                *tspan,
                                format!("undefined variable '{}'", name),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                    LValue::Field {
                        base,
                        field,
                        span: fspan,
                    } => {
                        if let Some(info) = env.get(base).cloned() {
                            if info.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *fspan,
                                    format!("cannot mutate field of moved value '{}'", base),
                                    vec![],
                                );
                            }
                            if !info.mutable {
                                self.error(
                                    "MVS_IMMUTABLE_WRITE",
                                    &f.name,
                                    *fspan,
                                    format!(
                                        "cannot mutate '{}.{}' because '{}' is a read-only borrow",
                                        base, field, base
                                    ),
                                    vec![format!(
                                        "change parameter signature to `mut {}: {}`",
                                        base,
                                        info.ty.display()
                                    )],
                                );
                            }
                            self.lookup_field_type(&info.ty, field, &f.name, *fspan)
                        } else {
                            self.error(
                                "UNKNOWN_VAR",
                                &f.name,
                                *fspan,
                                format!("undefined variable '{}'", base),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                    LValue::TableField {
                        table,
                        key,
                        field,
                        span: tspan,
                    } => {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *tspan);
                        let kty = self.check_expr(
                            key,
                            f,
                            active_tier,
                            env,
                            Some(&TypeExpr::Key(table.clone())),
                            false,
                        );
                        if kty != TypeExpr::Key(table.clone()) && kty != TypeExpr::U64 {
                            self.error(
                                "KEY_TYPE_MISMATCH",
                                &f.name,
                                key.span(),
                                format!("expected Key<{}>, found {}", table, kty.display()),
                                vec![],
                            );
                        }
                        self.lookup_table_field(table, field, &f.name, *tspan)
                    }
                    LValue::Index {
                        base,
                        index,
                        span: ispan,
                    } => {
                        let _ = self.check_expr(index, f, active_tier, env, None, false);
                        if let Some(vinfo) = env.get(base).cloned() {
                            if vinfo.moved {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *ispan,
                                    format!(
                                        "use of moved handle '{}' in index assignment (moved at line {})",
                                        base,
                                        vinfo.moved_line.unwrap_or(0)
                                    ),
                                    vec![format!("'{}' was moved via `take {}` and cannot be mutated afterward", base, base)],
                                );
                            }
                            if !vinfo.mutable {
                                self.error(
                                    "IMMUTABLE_MUTATION",
                                    &f.name,
                                    *ispan,
                                    format!(
                                        "cannot mutate element of immutable binding '{}'",
                                        base
                                    ),
                                    vec![format!("declare `let mut {} = ...;`", base)],
                                );
                            }
                            match vinfo.ty {
                                TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                                TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                                TypeExpr::Named(ref n) if parse_map_kv_tys(n).is_some() => {
                                    parse_map_kv_tys(n).unwrap().1
                                }
                                TypeExpr::Named(ref n)
                                    if n.starts_with("Vec<") && n.ends_with('>') =>
                                {
                                    TypeExpr::Named(n[4..n.len() - 1].to_string())
                                }
                                _ => TypeExpr::U64,
                            }
                        } else {
                            self.error(
                                "UNDEFINED_VAR",
                                &f.name,
                                *ispan,
                                format!("undefined collection '{}' in index assignment", base),
                                vec![],
                            );
                            TypeExpr::U64
                        }
                    }
                };
                let vty = self.check_expr(value, f, active_tier, env, Some(&target_ty), false);
                if self.arena_depth > 0 && is_heap_handle_ty(&vty) {
                    if let LValue::Var(tname, _) = target {
                        let t_depth = self.arena_vars.get(tname).copied().unwrap_or(0);
                        let v_depth = self.expr_arena_depth(value);
                        if v_depth > t_depth {
                            self.error(
                                "ARENA_ESCAPE_VIOLATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot assign arena-scoped value ({}) to outer variable '{}' (compile-time escape rejected!)",
                                    vty.display(),
                                    tname
                                ),
                                vec!["extract scalar values before exiting `arena { ... }` or allocate outside the arena".into()],
                            );
                        }
                    }
                }
                if vty.is_tainted() && !target_ty.is_tainted() {
                    self.error(
                        "INFO_FLOW_TAINTED_SINK",
                        &f.name,
                        *span,
                        format!(
                            "cannot write Tainted value ({}) into trusted storage ({}) without sanitize(...)",
                            vty.display(),
                            target_ty.display()
                        ),
                        vec!["wrap untrusted input with `sanitize(...)` before storing".into()],
                    );
                } else if !self.type_assignable(&vty, &target_ty) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "cannot assign {} to target of type {}",
                            vty.display(),
                            target_ty.display()
                        ),
                        vec![],
                    );
                }
            }
            Stmt::Return { value, span } => {
                let rty = match value {
                    Some(v) => self.check_expr(v, f, active_tier, env, Some(&f.ret_ty), false),
                    None => TypeExpr::Unit,
                };
                if let Some(Expr::Var(vn, vspan)) = value {
                    if let Some(vinfo) = env.get(vn) {
                        if !vinfo.owned && is_owned_heap_handle_ty(&vinfo.ty) {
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
                if self.arena_depth > 0 && is_heap_handle_ty(&rty) {
                    if let Some(v) = value {
                        if self.expr_arena_depth(v) > 0 {
                            self.error(
                                "ARENA_ESCAPE_VIOLATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot return arena-scoped value ({}) out of `arena {{ ... }}` (prevents dangling pointer!)",
                                    rty.display()
                                ),
                                vec!["return a scalar/copy value or allocate outside the arena block".into()],
                            );
                        }
                    }
                }
                if !self.type_assignable(&rty, &f.ret_ty) {
                    self.error(
                        "RETURN_TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "return value type {} is incompatible with function return type {}",
                            rty.display(),
                            f.ret_ty.display()
                        ),
                        vec![],
                    );
                }
            }
            Stmt::Fail {
                err_name,
                message,
                span,
            } => {
                if !f.fails.contains(err_name) {
                    self.error(
                        "UNDECLARED_FAILURE",
                        &f.name,
                        *span,
                        format!(
                            "function '{}' fails with '{}' which is not declared in `fails {{ ... }}`",
                            f.name, err_name
                        ),
                        vec![format!("add `{}` to `fails {{ {} }}` in function signature", err_name, err_name)],
                    );
                }
                if let Some(m) = message {
                    self.check_expr(m, f, active_tier, env, Some(&TypeExpr::Str), false);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let cty = self.check_expr(cond, f, active_tier, env, Some(&TypeExpr::Bool), false);
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("if condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                let mut then_env = env.clone();
                self.check_block(then_blk, f, active_tier, &mut then_env, None);
                if let Some(eb) = else_blk {
                    let mut else_env = env.clone();
                    self.check_block(eb, f, active_tier, &mut else_env, None);
                    // Merge move states: if moved in either non-terminating branch, mark moved
                    let then_term = block_always_terminates(then_blk);
                    let else_term = block_always_terminates(eb);
                    for (k, v) in env.iter_mut() {
                        let tm = !then_term && then_env.get(k).map(|x| x.moved).unwrap_or(false);
                        let em = !else_term && else_env.get(k).map(|x| x.moved).unwrap_or(false);
                        if tm || em || (then_term && else_term) {
                            v.moved = true;
                        }
                    }
                } else {
                    let then_term = block_always_terminates(then_blk);
                    if !then_term {
                        for (k, v) in env.iter_mut() {
                            if then_env.get(k).map(|x| x.moved).unwrap_or(false) {
                                v.moved = true;
                            }
                        }
                    }
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                let cty = self.check_expr(cond, f, active_tier, env, Some(&TypeExpr::Bool), false);
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("while condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                for inv in invariants {
                    self.check_expr(
                        inv,
                        f,
                        active_tier,
                        &mut env.clone(),
                        Some(&TypeExpr::Bool),
                        true,
                    );
                }
                if let Some(dec) = decreases {
                    let dty = self.check_expr(
                        dec,
                        f,
                        active_tier,
                        &mut env.clone(),
                        Some(&TypeExpr::U64),
                        true,
                    );
                    if !dty.is_numeric() {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            dec.span(),
                            format!(
                                "loop `decreases` measure must be numeric, found {}",
                                dty.display()
                            ),
                            vec![],
                        );
                    }
                }
                let mut body_env = env.clone();
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                let ity = self.check_expr(iter, f, active_tier, env, None, false);
                let elem_ty = match ity {
                    TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                    TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                    TypeExpr::Named(ref n) if n == "Vec" => TypeExpr::U64,
                    TypeExpr::Named(ref n) if n.starts_with("Vec<") && n.ends_with('>') => {
                        TypeExpr::Named(n[4..n.len() - 1].to_string())
                    }
                    _ => {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            iter.span(),
                            format!(
                                "`for {} in ...` requires Vec/Vec<T>, found {}",
                                var,
                                ity.display()
                            ),
                            vec![],
                        );
                        TypeExpr::U64
                    }
                };
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: elem_ty,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let st = self.check_expr(start, f, active_tier, env, Some(&TypeExpr::U64), false);
                let en = self.check_expr(end, f, active_tier, env, Some(&TypeExpr::U64), false);
                if !st.is_numeric() || !en.is_numeric() {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        start.span(),
                        "for range bounds must be numeric".into(),
                        vec![],
                    );
                }
                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: TypeExpr::U64,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                let st = self.check_expr(start, f, active_tier, env, Some(&TypeExpr::U64), false);
                let en = self.check_expr(end, f, active_tier, env, Some(&TypeExpr::U64), false);
                if !st.is_numeric() || !en.is_numeric() {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        start.span(),
                        "par_for range bounds must be numeric".into(),
                        vec![],
                    );
                }
                let outer_vars: BTreeSet<String> = env.keys().cloned().collect();
                let mut inner_vars = BTreeSet::new();
                inner_vars.insert(var.clone());
                self.check_par_for_race_freedom(body, var, &outer_vars, &mut inner_vars, &f.name);

                let mut body_env = env.clone();
                body_env.insert(
                    var.clone(),
                    VarInfo {
                        ty: TypeExpr::U64,
                        mutable: false,
                        linear: false,
                        owned: true,
                        moved: false,
                        moved_line: None,
                    },
                );
                self.check_block(body, f, active_tier, &mut body_env, None);
            }
            Stmt::Parallel { body, span } => {
                // Static Zero-Data-Race Disjointness Proof across all concurrent branches!
                let mut branch_rw: Vec<(BTreeSet<String>, BTreeSet<String>)> = Vec::new();
                for s in &body.stmts {
                    let mut writes = BTreeSet::new();
                    let mut reads = BTreeSet::new();
                    self.collect_stmt_rw(s, &mut writes, &mut reads);
                    branch_rw.push((writes, reads));
                }
                for i in 0..branch_rw.len() {
                    for j in (i + 1)..branch_rw.len() {
                        let (ref wi, ref ri) = branch_rw[i];
                        let (ref wj, ref rj) = branch_rw[j];
                        if let Some(conflict) = wi
                            .iter()
                            .find(|k| wj.contains(*k) || rj.contains(*k))
                            .or_else(|| wj.iter().find(|k| ri.contains(*k)))
                        {
                            self.error(
                                "DATA_RACE_CONFLICT",
                                &f.name,
                                *span,
                                format!(
                                    "parallel branches #{} and #{} conflict on shared state '{}' (compile-time data race rejected!)",
                                    i + 1,
                                    j + 1,
                                    conflict
                                ),
                                vec![format!(
                                    "separate writes to '{}' into distinct tables/variables or run sequentially",
                                    conflict
                                )],
                            );
                        }
                    }
                }
                self.check_block(body, f, active_tier, env, None);
            }
            Stmt::Spawn { body, span } => {
                let outer_vars: BTreeSet<String> = env.keys().cloned().collect();
                let mut inner_vars = BTreeSet::new();
                let mut taken_outer = BTreeSet::new();
                self.check_spawn_race_freedom(
                    body,
                    &outer_vars,
                    &mut inner_vars,
                    &mut taken_outer,
                    env,
                    &f.name,
                );
                let mut spawn_env = env.clone();
                for tv in &taken_outer {
                    if let Some(vi) = spawn_env.get_mut(tv) {
                        vi.owned = true;
                        vi.moved = false;
                    }
                }
                self.check_block(body, f, active_tier, &mut spawn_env, None);
                // Any outer owned handle moved via `take v` into `spawn` is moved in the parent!
                for tv in taken_outer {
                    if let Some(vi) = env.get_mut(&tv) {
                        vi.moved = true;
                        vi.moved_line = Some(span.line);
                    }
                }
            }
            Stmt::Arena { body, .. } => {
                let saved_vars = self.arena_vars.clone();
                self.arena_depth += 1;
                let mut arena_env = env.clone();
                self.check_block(body, f, active_tier, &mut arena_env, None);
                self.arena_depth -= 1;
                self.arena_vars = saved_vars;
            }
            Stmt::ExprStmt { expr, .. } => {
                self.check_expr(expr, f, active_tier, env, None, false);
            }
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        match expr {
            Expr::IntLit(v, _) => {
                if let Some(TypeExpr::U64) = expected {
                    if *v >= 0 {
                        return TypeExpr::U64;
                    }
                }
                if let Some(TypeExpr::I64) = expected {
                    return TypeExpr::I64;
                }
                // Default to u64 if >= 0 and fits u64 when expected is not i64
                if *v >= 0 {
                    TypeExpr::U64
                } else {
                    TypeExpr::I64
                }
            }
            Expr::FloatLit(_, _) => TypeExpr::F64,
            Expr::BoolLit(_, _) => TypeExpr::Bool,
            Expr::StrLit(_, _) => TypeExpr::Str,
            Expr::UnitLit(_) => TypeExpr::Unit,
            Expr::Old(inner, span) => {
                if !in_contract {
                    self.error(
                        "OLD_OUTSIDE_CONTRACT",
                        &f.name,
                        *span,
                        "`old(...)` can only be used inside `ensures` contract clauses".into(),
                        vec![],
                    );
                }
                self.check_expr(inner, f, active_tier, env, expected, in_contract)
            }
            Expr::Hole { name, span } => {
                self.hole_counter += 1;
                let id = name
                    .clone()
                    .unwrap_or_else(|| format!("hole_{}", self.hole_counter));
                let exp_ty = expected.cloned().unwrap_or(TypeExpr::Unit);
                let in_scope = env
                    .iter()
                    .filter(|(_, v)| !v.moved)
                    .map(|(k, v)| {
                        let m = if v.linear {
                            "take"
                        } else if v.mutable {
                            "mut"
                        } else {
                            "read"
                        };
                        (k.clone(), m.to_string(), v.ty.display())
                    })
                    .collect();
                let ensures_clauses = f.ensures.iter().map(fmt::format_expr).collect();
                self.holes.push(TypedHoleInfo {
                    id,
                    fn_name: f.name.clone(),
                    line: span.line,
                    col: span.col,
                    expected_type: exp_ty.display(),
                    available_effects: f.uses.clone(),
                    in_scope,
                    ensures_clauses,
                });
                exp_ty
            }
            Expr::Var(name, span) => {
                if let Some(info) = env.get(name).cloned() {
                    if info.moved && !in_contract {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved linear value '{}' (previously consumed at line {})",
                                name,
                                info.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "linear typestate '{}' can only be consumed once (prevents double-spend / illegal state reuse)",
                                name
                            )],
                        );
                    }
                    info.ty
                } else {
                    self.error(
                        "UNKNOWN_VAR",
                        &f.name,
                        *span,
                        format!("undefined variable '{}'", name),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
            Expr::Unary {
                op,
                expr: inner,
                span,
            } => {
                let ity = self.check_expr(inner, f, active_tier, env, expected, in_contract);
                match op {
                    UnaryOp::Not => {
                        if ity != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("operator '!' expects bool, found {}", ity.display()),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    UnaryOp::Neg => {
                        let ity = self.resolve_alias(&ity).clone();
                        if !ity.is_numeric() {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("unary '-' expects numeric type, found {}", ity.display()),
                                vec![],
                            );
                        }
                        if ity == TypeExpr::F64 {
                            TypeExpr::F64
                        } else {
                            TypeExpr::I64
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let raw_lty = self.check_expr(lhs, f, active_tier, env, None, in_contract);
                let lty = self.resolve_alias(&raw_lty).clone();
                let raw_rty = self.check_expr(rhs, f, active_tier, env, Some(&lty), in_contract);
                let rty = self.resolve_alias(&raw_rty).clone();
                let lhs_tp =
                    matches!(&lty, TypeExpr::Named(n) if self.active_type_params.contains(n));
                let rhs_tp =
                    matches!(&rty, TypeExpr::Named(n) if self.active_type_params.contains(n));
                match op {
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::WrapAdd
                    | BinOp::WrapSub
                    | BinOp::WrapMul
                    | BinOp::Div
                    | BinOp::Mod => {
                        if (!lty.is_numeric() && !lhs_tp) || (!rty.is_numeric() && !rhs_tp) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "arithmetic '{}' requires numeric operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        if lhs_tp {
                            lty
                        } else if lty == TypeExpr::F64 || rty == TypeExpr::F64 {
                            TypeExpr::F64
                        } else if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        if !matches!(lty, TypeExpr::U64 | TypeExpr::I64)
                            || !matches!(rty, TypeExpr::U64 | TypeExpr::I64)
                        {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "bitwise '{}' requires integer operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        if (!lty.is_numeric() && !lhs_tp) || (!rty.is_numeric() && !rhs_tp) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "comparison '{}' requires numeric operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    BinOp::Eq | BinOp::Ne => TypeExpr::Bool,
                    BinOp::And | BinOp::Or => {
                        if lty != TypeExpr::Bool || rty != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "logical '{}' requires bool operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                }
            }
            Expr::FieldAccess {
                expr: inner,
                field,
                span,
            } => {
                let bty = self.check_expr(inner, f, active_tier, env, None, in_contract);
                self.lookup_field_type(&bty, field, &f.name, *span)
            }
            Expr::TableIndex { table, key, span } => {
                if self.tables.contains_key(table) {
                    if !in_contract {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *span);
                    }
                    let _kty = self.check_expr(
                        key,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Key(table.clone())),
                        in_contract,
                    );
                    TypeExpr::Named(table.clone())
                } else if let Some(vinfo) = env.get(table).cloned() {
                    if vinfo.moved && !in_contract {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved handle '{}' in index expression (moved at line {})",
                                table,
                                vinfo.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "'{}' was moved via `take {}` and can no longer be indexed",
                                table, table
                            )],
                        );
                    }
                    let _kty = self.check_expr(key, f, active_tier, env, None, in_contract);
                    match vinfo.ty {
                        TypeExpr::Named(ref n) if n == "Vec<f64>" => TypeExpr::F64,
                        TypeExpr::Named(ref n) if n == "Vec<str>" => TypeExpr::Str,
                        TypeExpr::Named(ref n) if n == "Vec" => TypeExpr::U64,
                        TypeExpr::Named(ref n) if parse_map_kv_tys(n).is_some() => {
                            parse_map_kv_tys(n).unwrap().1
                        }
                        TypeExpr::Named(ref n) if n.starts_with("Vec<") && n.ends_with('>') => {
                            TypeExpr::Named(n[4..n.len() - 1].to_string())
                        }
                        other => {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("cannot index value of type {}", other.display()),
                                vec![],
                            );
                            TypeExpr::U64
                        }
                    }
                } else {
                    if !in_contract {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *span);
                    }
                    let _kty = self.check_expr(
                        key,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Key(table.clone())),
                        in_contract,
                    );
                    TypeExpr::Named(table.clone())
                }
            }
            Expr::StructLit { name, fields, span } => {
                if let Some(sdef) = self.structs.get(name).cloned() {
                    for (fname, fexpr) in fields {
                        if let Some(fd) = sdef.fields.iter().find(|x| &x.name == fname) {
                            let vty = self.check_expr(
                                fexpr,
                                f,
                                active_tier,
                                env,
                                Some(&fd.ty),
                                in_contract,
                            );
                            if !self.type_assignable(&vty, &fd.ty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    fexpr.span(),
                                    format!(
                                        "field '{}.{}' expects {}, found {}",
                                        name,
                                        fname,
                                        fd.ty.display(),
                                        vty.display()
                                    ),
                                    vec![],
                                );
                            }
                        } else {
                            self.error(
                                "UNKNOWN_FIELD",
                                &f.name,
                                *span,
                                format!("struct '{}' has no field '{}'", name, fname),
                                vec![],
                            );
                        }
                    }
                    TypeExpr::Named(name.clone())
                } else {
                    self.error(
                        "UNKNOWN_STRUCT",
                        &f.name,
                        *span,
                        format!("undefined struct '{}'", name),
                        vec![],
                    );
                    TypeExpr::Named(name.clone())
                }
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                span,
            } => {
                if let Some(ts) = self.typestates.get(typestate).cloned() {
                    if let Some(vdef) = ts.variants.iter().find(|v| &v.name == variant) {
                        for (fname, fexpr) in fields {
                            if let Some(fd) = vdef.fields.iter().find(|x| &x.name == fname) {
                                let vty = self.check_expr(
                                    fexpr,
                                    f,
                                    active_tier,
                                    env,
                                    Some(&fd.ty),
                                    in_contract,
                                );
                                if !self.type_assignable(&vty, &fd.ty) {
                                    self.error(
                                        "TYPE_MISMATCH",
                                        &f.name,
                                        fexpr.span(),
                                        format!(
                                            "variant '{}.{}' field '{}' expects {}, found {}",
                                            typestate,
                                            variant,
                                            fname,
                                            fd.ty.display(),
                                            vty.display()
                                        ),
                                        vec![],
                                    );
                                }
                            }
                        }
                        // Also mark any typestate param of the same typestate as transitioned/consumed if fields were read from it?
                        // No, explicit `take` / move handles consumption cleanly; however if constructing a new variant in a fn taking `take p: Payment<Pending>`,
                        // let's check explicit consumption via `consume(...)` OR direct return / transition!
                        // Wait: if someone writes `Payment.Settled { receipt: id }` inside `fn settle(take p: Payment<Pending>)`,
                        // p's fields were read and we transitioned `Payment` to a new state. Let's mark a `take` typestate param as consumed ONLY if it's explicitly moved via `take p` or returned, OR transitioned when constructing a new variant of the same typestate!
                        // Wait: if we mark it consumed when constructing `Payment.Settled` AND then someone ALSO writes `take p` again later, it catches double-spend!
                        // Even cleaner: let's ONLY consume a `take` linear variable when passed as `take var` OR returned OR `consume(take var)`. And if a function takes `take p: Payment<Pending>` and reads `p.amount` without ever passing `take p` elsewhere, wait — in `settle(take p: Payment<Pending>)` the function itself consumes `p` by returning `Payment<Settled>`!
                        // So let's mark `p` as consumed if the user passes `take p` to a callee OR transitions to another variant of the SAME typestate (only once; a second transition of the same typestate checks if another unconsumed token exists or flags double transition!).
                        for info in env.values_mut() {
                            if let TypeExpr::Typestate(ref ts_name, ref v_name) = info.ty {
                                if ts_name == typestate && v_name != variant && !info.moved {
                                    info.moved = true;
                                    info.moved_line = Some(span.line);
                                    break;
                                }
                            }
                        }
                    } else {
                        self.error(
                            "UNKNOWN_VARIANT",
                            &f.name,
                            *span,
                            format!("typestate '{}' has no variant '{}'", typestate, variant),
                            vec![],
                        );
                    }
                } else {
                    self.error(
                        "UNKNOWN_TYPESTATE",
                        &f.name,
                        *span,
                        format!("undefined typestate '{}'", typestate),
                        vec![],
                    );
                }
                TypeExpr::Typestate(typestate.clone(), variant.clone())
            }
            Expr::Call { callee, args, span } => {
                // Builtin `secret(val)` helper for testing/wrapping Secret values
                if callee == "secret" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Secret("owner".into(), Box::new(inner));
                }
                if callee == "taint" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Tainted(Box::new(inner));
                }

                // Built-in test assertions: `assert(cond)` and `assert_eq(a, b)`
                if callee == "assert" && args.len() == 1 {
                    let cty = self.check_expr(
                        &args[0].expr,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Bool),
                        in_contract,
                    );
                    if cty != TypeExpr::Bool {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            args[0].span,
                            format!("assert expects bool, found {}", cty.display()),
                            vec![],
                        );
                    }
                    return TypeExpr::Unit;
                }
                if callee == "assert_eq" && args.len() == 2 {
                    let t0 = self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    let _ =
                        self.check_expr(&args[1].expr, f, active_tier, env, Some(&t0), in_contract);
                    return TypeExpr::Unit;
                }

                // MVS Aliasing check across call arguments!
                let mut mut_roots: BTreeSet<String> = BTreeSet::new();
                let mut all_roots: BTreeSet<String> = BTreeSet::new();
                for arg in args {
                    if let Some(root) = expr_root_var(&arg.expr) {
                        if arg.mode == ParamMode::Mut {
                            if mut_roots.contains(&root) || all_roots.contains(&root) {
                                self.error(
                                    "MVS_ALIASING_VIOLATION",
                                    &f.name,
                                    arg.span,
                                    format!(
                                        "mutable aliasing violation: '{}' cannot be passed as `mut` alongside another active borrow in the same call to '{}'",
                                        root, callee
                                    ),
                                    vec!["Mutable Value Semantics enforces exclusive access: pass distinct variables or copy/split first".into()],
                                );
                            }
                            mut_roots.insert(root.clone());
                        } else if mut_roots.contains(&root) {
                            self.error(
                                "MVS_ALIASING_VIOLATION",
                                &f.name,
                                arg.span,
                                format!(
                                    "mutable aliasing violation: '{}' is borrowed both mutably and immutably in call to '{}'",
                                    root, callee
                                ),
                                vec![],
                            );
                        }
                        all_roots.insert(root);
                    }
                }

                if let Some(target_fn) = self.fns.get(callee).cloned() {
                    // Check Tier boundary!
                    if active_tier == Tier::Client && target_fn.tier == Tier::Server {
                        self.error(
                            "TIER_BOUNDARY_VIOLATION",
                            &f.name,
                            *span,
                            format!(
                                "@client code cannot directly call @server function '{}'",
                                callee
                            ),
                            vec![format!(
                                "wrap the call in an explicit RPC boundary: `@server {{ {}(...) }}`",
                                callee
                            )],
                        );
                    }
                    // Check Effects propagation (discharged if handled in enclosing `handle ... with Eff`)
                    for eff in &target_fn.uses {
                        if !f.uses.contains(eff) && !self.handled_effects.contains(eff) {
                            self.error(
                                "UNDECLARED_EFFECT",
                                &f.name,
                                *span,
                                format!(
                                    "calling '{}' requires effect '{}', which is not declared in '{}'`s `uses {{ ... }}`",
                                    callee, eff, f.name
                                ),
                                vec![format!("add `{}` to `uses {{ ... }}` on function '{}'", eff, f.name)],
                            );
                        }
                    }
                    // Check Failures propagation
                    for err in &target_fn.fails {
                        if !f.fails.contains(err) {
                            self.error(
                                "UNDECLARED_FAILURE",
                                &f.name,
                                *span,
                                format!(
                                    "calling '{}' may fail with '{}', not declared in '{}'`s `fails {{ ... }}`",
                                    callee, err, f.name
                                ),
                                vec![format!("add `{}` to `fails {{ ... }}` on function '{}'", err, f.name)],
                            );
                        }
                    }
                    // Check argument count, modes, types, and moves
                    if args.len() != target_fn.params.len() {
                        self.error(
                            "ARG_COUNT_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "function '{}' expects {} arguments, got {}",
                                callee,
                                target_fn.params.len(),
                                args.len()
                            ),
                            vec![],
                        );
                    }
                    let mut generic_subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
                    for (arg, param) in args.iter().zip(target_fn.params.iter()) {
                        if param.mode == ParamMode::Mut && arg.mode != ParamMode::Mut {
                            self.error(
                                "MVS_MISSING_MUT",
                                &f.name,
                                arg.span,
                                format!(
                                    "parameter '{}' of '{}' requires explicit `mut` at call site",
                                    param.name, callee
                                ),
                                vec![format!(
                                    "pass argument as `mut {}`",
                                    fmt::format_expr(&arg.expr)
                                )],
                            );
                        }
                        if param.mode == ParamMode::Take && arg.mode != ParamMode::Take {
                            self.error(
                                "AFFINE_MISSING_TAKE",
                                &f.name,
                                arg.span,
                                format!(
                                    "parameter '{}' of '{}' takes ownership; mark call argument with `take`",
                                    param.name, callee
                                ),
                                vec![format!("pass argument as `take {}`", fmt::format_expr(&arg.expr))],
                            );
                        }
                        let expected_param_ty = subst_type_expr(&param.ty, &generic_subst);
                        let is_unbound_tp = matches!(&expected_param_ty, TypeExpr::Named(tp) if target_fn.type_params.contains(tp));
                        let aty = self.check_expr(
                            &arg.expr,
                            f,
                            active_tier,
                            env,
                            if is_unbound_tp {
                                None
                            } else {
                                Some(&expected_param_ty)
                            },
                            in_contract,
                        );
                        let resolved_param_ty = if let TypeExpr::Named(tp) = &expected_param_ty {
                            if target_fn.type_params.contains(tp) {
                                generic_subst.insert(tp.clone(), aty.clone());
                                aty.clone()
                            } else {
                                expected_param_ty
                            }
                        } else {
                            expected_param_ty
                        };
                        if aty.is_secret() && !resolved_param_ty.is_secret() {
                            self.error(
                                "INFO_FLOW_SECRET_LEAK",
                                &f.name,
                                arg.span,
                                format!(
                                    "cannot pass Secret value ({}) to non-secret parameter '{}' ({})",
                                    aty.display(),
                                    param.name,
                                    resolved_param_ty.display()
                                ),
                                vec!["use `audit declassify(...)` at an audited boundary if intentional".into()],
                            );
                        } else if aty.is_tainted() && !resolved_param_ty.is_tainted() {
                            self.error(
                                "INFO_FLOW_TAINTED_SINK",
                                &f.name,
                                arg.span,
                                format!(
                                    "cannot pass Tainted value ({}) to trusted parameter '{}' ({})",
                                    aty.display(),
                                    param.name,
                                    resolved_param_ty.display()
                                ),
                                vec!["wrap argument with `sanitize(...)` first".into()],
                            );
                        } else if !self.type_assignable(&aty, &resolved_param_ty) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                arg.span,
                                format!(
                                    "argument for '{}' expects {}, found {}",
                                    param.name,
                                    resolved_param_ty.display(),
                                    aty.display()
                                ),
                                vec![],
                            );
                        }
                        // Check mutability if passing `mut x`
                        if arg.mode == ParamMode::Mut {
                            if let Some(root) = expr_root_var(&arg.expr) {
                                if let Some(info) = env.get(&root) {
                                    if !info.mutable {
                                        self.error(
                                            "MVS_IMMUTABLE_BORROW_AS_MUT",
                                            &f.name,
                                            arg.span,
                                            format!(
                                                "cannot pass immutable variable '{}' as `mut`",
                                                root
                                            ),
                                            vec![format!("declare '{}' as `mut`", root)],
                                        );
                                    }
                                }
                            }
                        }
                        // Record ownership move if `take` (and reject moving from a non-owned borrow!)
                        if param.mode == ParamMode::Take || arg.mode == ParamMode::Take {
                            if let Expr::Var(vname, vspan) = &arg.expr {
                                let borrow_err = env.get(vname).and_then(|info| {
                                    if !info.owned && is_owned_heap_handle_ty(&info.ty) {
                                        Some(info.ty.display())
                                    } else {
                                        None
                                    }
                                });
                                if let Some(ty_disp) = borrow_err {
                                    self.error(
                                        "MVS_MOVE_FROM_BORROW",
                                        &f.name,
                                        *vspan,
                                        format!(
                                            "cannot move borrowed handle '{}' ({}) via `take`",
                                            vname, ty_disp
                                        ),
                                        vec![format!(
                                            "change parameter '{}' on '{}' to `take {}: {}`",
                                            vname, f.name, vname, ty_disp
                                        )],
                                    );
                                }
                                if let Some(info) = env.get_mut(vname) {
                                    info.moved = true;
                                    info.moved_line = Some(vspan.line);
                                }
                            }
                        }
                    }
                    // Verify trait bounds on generic function calls!
                    for (tp, req_trait) in &target_fn.type_bounds {
                        if let Some(cty) = generic_subst.get(tp) {
                            let cty_name = cty.display();
                            let satisfied = self
                                .impl_traits
                                .contains(&(cty_name.clone(), req_trait.clone()))
                                || self
                                    .active_type_bounds
                                    .get(&cty_name)
                                    .is_some_and(|bs| bs.contains(req_trait));
                            if !satisfied {
                                self.error(
                                    "TRAIT_BOUND_NOT_SATISFIED",
                                    &f.name,
                                    *span,
                                    format!(
                                        "type '{}' does not satisfy trait bound `{}: {}` required by '{}'",
                                        cty_name, tp, req_trait, callee
                                    ),
                                    vec![format!("add `impl {} for {} {{ ... }}`", req_trait, cty_name)],
                                );
                            }
                        }
                    }
                    subst_type_expr(&target_fn.ret_ty, &generic_subst)
                } else if let Some(ef) = self.extern_fns.get(callee).cloned() {
                    // Zero-Trust Safe FFI:
                    //   1. Caller MUST explicitly declare `uses { Ffi }`
                    //   2. Return value is AUTOMATICALLY wrapped in `Tainted<T>`!
                    self.require_effect("Ffi", f, *span);
                    if args.len() != ef.params.len() {
                        self.error(
                            "ARG_COUNT_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "extern fn '{}' expects {} arguments, got {}",
                                callee,
                                ef.params.len(),
                                args.len()
                            ),
                            vec![],
                        );
                    }
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        let aty = self.check_expr(
                            &arg.expr,
                            f,
                            active_tier,
                            env,
                            Some(&param.ty),
                            in_contract,
                        );
                        if aty.is_secret() {
                            self.error(
                                "INFO_FLOW_SECRET_LEAK",
                                &f.name,
                                arg.span,
                                format!(
                                    "cannot pass Secret value ({}) across untrusted FFI boundary '{}'",
                                    aty.display(),
                                    callee
                                ),
                                vec!["use `audit declassify(...)` before passing secrets to FFI".into()],
                            );
                        }
                    }
                    if ef.ret_ty == TypeExpr::Unit {
                        TypeExpr::Unit
                    } else {
                        TypeExpr::Tainted(Box::new(ef.ret_ty))
                    }
                } else if let Some(cinfo) = env.get(callee).cloned() {
                    if let TypeExpr::Named(ref cname) = cinfo.ty {
                        if let Some(inner) = cname
                            .strip_prefix("__Closure<")
                            .and_then(|s| s.strip_suffix('>'))
                        {
                            if let Some((arity_s, ret_s)) = inner.split_once('|') {
                                let expected_arity: usize = arity_s.parse().unwrap_or(0);
                                if args.len() != expected_arity {
                                    self.error(
                                        "ARG_COUNT_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "closure '{}' expects {} argument(s), got {}",
                                            callee,
                                            expected_arity,
                                            args.len()
                                        ),
                                        vec![],
                                    );
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match ret_s {
                                    "i64" => TypeExpr::I64,
                                    "f64" => TypeExpr::F64,
                                    "bool" => TypeExpr::Bool,
                                    "str" => TypeExpr::Str,
                                    "unit" => TypeExpr::Unit,
                                    _ => TypeExpr::U64,
                                };
                            }
                        }
                    }
                    self.error(
                        "UNKNOWN_FUNCTION",
                        &f.name,
                        *span,
                        format!("undefined function '{}'", callee),
                        vec![],
                    );
                    TypeExpr::Unit
                } else {
                    self.error(
                        "UNKNOWN_FUNCTION",
                        &f.name,
                        *span,
                        format!("undefined function '{}'", callee),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                // Built-in system effects & table operations!
                match receiver.as_str() {
                    "Clock" => {
                        self.require_effect("Clock", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Rand" => {
                        self.require_effect("Rand", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Net" => {
                        self.require_effect("Net", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot transmit Secret value ({}) over network via Net.{}",
                                        aty.display(),
                                        method
                                    ),
                                    vec!["use `audit declassify(...)` at an explicit boundary"
                                        .into()],
                                );
                            }
                        }
                        match method.as_str() {
                            "send" => TypeExpr::Unit,
                            "node_id" | "http_serve" => TypeExpr::U64,
                            "http_get" | "http_post" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            _ => TypeExpr::U64,
                        }
                    }
                    "Str" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "len" | "byte_at" | "to_u64" => TypeExpr::U64,
                            "eq_slice" | "slice_eq" | "eq" | "contains" | "starts_with"
                            | "ends_with" => TypeExpr::Bool,
                            "concat" | "slice" | "trim" | "replace" => TypeExpr::Str,
                            _ => TypeExpr::U64,
                        }
                    }
                    "Time" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Fs" => {
                        self.require_effect("Fs", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot write Secret value ({}) to filesystem via Fs.{}",
                                        aty.display(),
                                        method
                                    ),
                                    vec!["use `audit declassify(...)` at an explicit boundary"
                                        .into()],
                                );
                            }
                        }
                        match method.as_str() {
                            "read_text" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            "write_text" => TypeExpr::Bool,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Json" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "parse" => TypeExpr::Named("JsonDoc".into()),
                            "get_u64" => TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                            "get_str" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                            _ => TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                        }
                    }
                    "Io" => {
                        self.require_effect("Io", f, *span);
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "argc" | "check_z3_buf" => TypeExpr::U64,
                            "arg" | "read_file" | "read_sibling" => TypeExpr::Str,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Out" => {
                        self.require_effect("Out", f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    "cannot emit Secret value into Out buffer".into(),
                                    vec![],
                                );
                            }
                        }
                        match method.as_str() {
                            "len" => TypeExpr::U64,
                            "snapshot" => TypeExpr::Str,
                            "write_file" | "write_exec_file" => TypeExpr::Bool,
                            _ => TypeExpr::Unit,
                        }
                    }
                    "Console" | "AuditLog" => {
                        self.require_effect(receiver, f, *span);
                        for a in args {
                            let aty =
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            if aty.is_secret() {
                                self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "information-flow policy violation: cannot emit Secret value ({}) to sink '{}.{}'",
                                        aty.display(),
                                        receiver,
                                        method
                                    ),
                                    vec![
                                        "remove secret field from log/console call".into(),
                                        "or wrap with `audit declassify(...)` if explicitly audited".into(),
                                    ],
                                );
                            }
                            if receiver == "AuditLog" && aty.is_tainted() {
                                self.error(
                                    "INFO_FLOW_TAINTED_SINK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "cannot write Tainted value ({}) to AuditLog without sanitize(...)",
                                        aty.display()
                                    ),
                                    vec!["wrap untrusted input with `sanitize(...)`".into()],
                                );
                            }
                        }
                        if receiver == "AuditLog" {
                            TypeExpr::U64
                        } else {
                            TypeExpr::Unit
                        }
                    }
                    "Gpu" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "matmul_f32"
                            | "matmul_f16"
                            | "matmul_f16_relu"
                            | "matmul_f16_gelu"
                            | "rmsnorm"
                            | "mlp_f16"
                            | "softmax"
                            | "flash_attention_f16"
                            | "transformer_block_f16"
                            | "gemv_q4_f16" => TypeExpr::F64,
                            _ => TypeExpr::U64,
                        }
                    }
                    "Vec" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "new_f64" => TypeExpr::Named("Vec<f64>".into()),
                            "new_str" => TypeExpr::Named("Vec<str>".into()),
                            _ => {
                                if let Some(TypeExpr::Named(n)) = expected {
                                    if n.starts_with("Vec<") && n.ends_with('>') {
                                        return TypeExpr::Named(n.clone());
                                    }
                                }
                                TypeExpr::Named("Vec".into())
                            }
                        }
                    }
                    "Map" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if method == "new_str" {
                            TypeExpr::Named("Map<str,u64>".into())
                        } else if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Map<") || n == "StrMap" {
                                TypeExpr::Named(n.clone())
                            } else {
                                TypeExpr::Named("Map".into())
                            }
                        } else {
                            TypeExpr::Named("Map".into())
                        }
                    }
                    "StrMap" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Map<str,u64>".into())
                    }
                    "Channel" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Channel<") {
                                return TypeExpr::Named(n.clone());
                            }
                        }
                        TypeExpr::Named("Channel".into())
                    }
                    "Task" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        match method.as_str() {
                            "join_all" => TypeExpr::Unit,
                            _ => {
                                self.error(
                                    "UNKNOWN_METHOD",
                                    &f.name,
                                    *span,
                                    format!("Task has no method '{}'", method),
                                    vec![],
                                );
                                TypeExpr::Unit
                            }
                        }
                    }
                    "Tensor" => {
                        if method == "load_gguf" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Tensor".into())
                    }
                    "KvCache" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("KvCache".into())
                    }
                    "HttpRouter" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("HttpRouter".into())
                    }
                    "Gguf" => {
                        if method == "open" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Gguf".into())
                    }
                    "Arena" | "Mem" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::U64
                    }
                    "Tokenizer" => {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        TypeExpr::Named("Tokenizer".into())
                    }
                    other => {
                        if let Some(vinfo) = env.get(other).cloned() {
                            if method == "__drop" {
                                return TypeExpr::Unit;
                            }
                            if vinfo.moved && !in_contract {
                                self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *span,
                                    format!(
                                        "use of moved value '{}' in '{}.{}' (previously moved at line {})",
                                        other,
                                        other,
                                        method,
                                        vinfo.moved_line.unwrap_or(0)
                                    ),
                                    vec![format!(
                                        "'{}' transferred ownership via `take {}` and cannot be used afterward",
                                        other, other
                                    )],
                                );
                            }
                            if vinfo.ty == TypeExpr::Named("Vec".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::U64),
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set" | "pop")
                                    && !vinfo.mutable
                                {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" | "set_unchecked" => TypeExpr::Unit,
                                    "get" | "get_unchecked" | "len" | "pop" | "sum" | "fold" => {
                                        TypeExpr::U64
                                    }
                                    "map" | "filter" => TypeExpr::Named("Vec".into()),
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Map".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::U64),
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "set" | "remove") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Map",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Map.new();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "set" => TypeExpr::Unit,
                                    "get" | "len" => TypeExpr::U64,
                                    "has" | "remove" => TypeExpr::Bool,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Map has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Vec<f64>".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec<f64>",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new_f64();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" | "set_unchecked" => TypeExpr::Unit,
                                    "get" | "get_unchecked" | "sum" => TypeExpr::F64,
                                    "len" => TypeExpr::U64,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec<f64> has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Vec<str>".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                if matches!(method.as_str(), "push" | "set") && !vinfo.mutable {
                                    self.error(
                                        "IMMUTABLE_MUTATION",
                                        &f.name,
                                        *span,
                                        format!(
                                            "cannot call mutating method '{}.{}' on immutable Vec<str>",
                                            other, method
                                        ),
                                        vec![format!("declare `let mut {} = Vec.new_str();`", other)],
                                    );
                                }
                                return match method.as_str() {
                                    "push" | "set" => TypeExpr::Unit,
                                    "get" => TypeExpr::Str,
                                    "len" => TypeExpr::U64,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Vec<str> has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if let TypeExpr::Named(ref vn) = vinfo.ty {
                                if vn.starts_with("Vec<")
                                    && vn.ends_with('>')
                                    && vn != "Vec<f64>"
                                    && vn != "Vec<str>"
                                {
                                    let elem_name = vn[4..vn.len() - 1].to_string();
                                    let elem_ty = TypeExpr::Named(elem_name);
                                    for a in args {
                                        self.check_expr(
                                            &a.expr,
                                            f,
                                            active_tier,
                                            env,
                                            None,
                                            in_contract,
                                        );
                                    }
                                    if matches!(method.as_str(), "push" | "set" | "set_unchecked")
                                        && !vinfo.mutable
                                    {
                                        self.error(
                                            "IMMUTABLE_MUTATION",
                                            &f.name,
                                            *span,
                                            format!(
                                                "cannot call mutating method '{}.{}' on immutable {}",
                                                other, method, vn
                                            ),
                                            vec![format!("declare `let mut {} = ...;`", other)],
                                        );
                                    }
                                    return match method.as_str() {
                                        "push" | "set" | "set_unchecked" | "__drop" => {
                                            TypeExpr::Unit
                                        }
                                        "get" | "get_unchecked" => elem_ty,
                                        "len" => TypeExpr::U64,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", vn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if let TypeExpr::Named(ref mn) = vinfo.ty {
                                if let Some((kty, vty)) = parse_map_kv_tys(mn) {
                                    if method == "set" {
                                        if let Some(ka) = args.first() {
                                            let kt = self.check_expr(
                                                &ka.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&kty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&kt, &kty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    ka.span,
                                                    format!(
                                                        "Map key type mismatch: expected {}, found {}",
                                                        kty.display(),
                                                        kt.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                        if let Some(va) = args.get(1) {
                                            let vt = self.check_expr(
                                                &va.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&vty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&vt, &vty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    va.span,
                                                    format!(
                                                        "Map value type mismatch: expected {}, found {}",
                                                        vty.display(),
                                                        vt.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                    } else {
                                        for a in args {
                                            self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&kty),
                                                in_contract,
                                            );
                                        }
                                    }
                                    if matches!(method.as_str(), "set" | "remove") && !vinfo.mutable
                                    {
                                        self.error(
                                            "IMMUTABLE_MUTATION",
                                            &f.name,
                                            *span,
                                            format!(
                                                "cannot call mutating method '{}.{}' on immutable {}",
                                                other, method, mn
                                            ),
                                            vec![format!("declare `let mut {} = {}.new();`", other, mn)],
                                        );
                                    }
                                    return match method.as_str() {
                                        "set" => TypeExpr::Unit,
                                        "get" => vty,
                                        "len" => TypeExpr::U64,
                                        "has" | "remove" => TypeExpr::Bool,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", mn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if let TypeExpr::Named(ref cn) = vinfo.ty {
                                if let Some(elem_ty) = parse_channel_elem_ty(cn) {
                                    if method == "send" {
                                        if let Some(a) = args.first() {
                                            let aty = self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&elem_ty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&aty, &elem_ty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    a.span,
                                                    format!(
                                                        "Channel send type mismatch: expected {}, found {}",
                                                        elem_ty.display(),
                                                        aty.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                            if is_non_channel_owned_handle_ty(&elem_ty) {
                                                if a.mode != ParamMode::Take {
                                                    if let Some(vn) = expr_root_var(&a.expr) {
                                                        self.error(
                                                            "CONCURRENT_SEND_REQUIRES_TAKE",
                                                            &f.name,
                                                            a.span,
                                                            format!(
                                                                "sending owned heap handle '{}' ({}) over '{}' requires explicit ownership transfer `take {}` (prevents cross-thread data race & double-free!)",
                                                                vn,
                                                                elem_ty.display(),
                                                                other,
                                                                vn
                                                            ),
                                                            vec![format!("{}.send(take {})", other, vn)],
                                                        );
                                                    }
                                                } else if let Some(vn) = expr_root_var(&a.expr) {
                                                    if let Some(src_info) = env.get_mut(&vn) {
                                                        if !src_info.owned {
                                                            self.error(
                                                                "MVS_MOVE_FROM_BORROW",
                                                                &f.name,
                                                                a.span,
                                                                format!(
                                                                    "cannot transfer ownership via `take {}` into '{}' because '{}' is borrowed",
                                                                    vn, other, vn
                                                                ),
                                                                vec![format!(
                                                                    "accept parameter as `take {}: {}`",
                                                                    vn,
                                                                    src_info.ty.display()
                                                                )],
                                                            );
                                                        } else {
                                                            src_info.moved = true;
                                                            src_info.moved_line = Some(a.span.line);
                                                        }
                                                    }
                                                }
                                            } else if a.mode == ParamMode::Take {
                                                if let Some(vn) = expr_root_var(&a.expr) {
                                                    if let Some(src_info) = env.get_mut(&vn) {
                                                        src_info.moved = true;
                                                        src_info.moved_line = Some(a.span.line);
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        for a in args {
                                            self.check_expr(
                                                &a.expr,
                                                f,
                                                active_tier,
                                                env,
                                                None,
                                                in_contract,
                                            );
                                        }
                                    }
                                    return match method.as_str() {
                                        "send" | "__retain" => TypeExpr::Unit,
                                        "recv" => elem_ty,
                                        "len" => TypeExpr::U64,
                                        _ => {
                                            self.error(
                                                "UNKNOWN_METHOD",
                                                &f.name,
                                                *span,
                                                format!("{} has no method '{}'", cn, method),
                                                vec![],
                                            );
                                            TypeExpr::Unit
                                        }
                                    };
                                }
                            }
                            if vinfo.ty == TypeExpr::Named("Tensor".into()) {
                                if method == "save_gguf" {
                                    self.require_effect("Fs", f, *span);
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "rows" | "cols" | "argmax" => TypeExpr::U64,
                                    "save_gguf" => TypeExpr::Bool,
                                    "get" | "sum" | "mse_loss" => TypeExpr::F64,
                                    "set" | "sgd_step" => TypeExpr::Unit,
                                    "add" | "matmul" | "gelu" | "softmax" | "rmsnorm"
                                    | "backward_mse" | "linear_backward_w" | "quantize_q4"
                                    | "matmul_q4" | "transpose" | "silu" | "rope" => {
                                        TypeExpr::Named("Tensor".into())
                                    }
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Tensor has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("KvCache".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "append" => TypeExpr::Unit,
                                    "len" => TypeExpr::U64,
                                    "attend" => TypeExpr::Named("Tensor".into()),
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("KvCache has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Gguf".into()) {
                                if method == "save" {
                                    self.require_effect("Fs", f, *span);
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "add_tensor" | "add_q4_tensor" | "set_meta_u64" => {
                                        TypeExpr::Unit
                                    }
                                    "save" => TypeExpr::Bool,
                                    "count" | "get_meta_u64" => TypeExpr::U64,
                                    "get_tensor" => TypeExpr::Named("Tensor".into()),
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Gguf has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("JsonDoc".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "is_valid" | "has" | "get_bool" => TypeExpr::Bool,
                                    "len" => TypeExpr::U64,
                                    "get_u64" => TypeExpr::Tainted(Box::new(TypeExpr::U64)),
                                    "get_str" => TypeExpr::Tainted(Box::new(TypeExpr::Str)),
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("JsonDoc has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("Tokenizer".into()) {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "add_token" | "vocab_size" => TypeExpr::U64,
                                    "encode" => TypeExpr::Named("Vec".into()),
                                    "decode" => TypeExpr::Str,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("Tokenizer has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            if vinfo.ty == TypeExpr::Named("HttpRouter".into()) {
                                if matches!(method.as_str(), "serve" | "serve_async") {
                                    self.require_effect("Net", f, *span);
                                }
                                if method == "route_fn" {
                                    if args.len() != 3 {
                                        self.error(
                                            "ARG_COUNT_MISMATCH",
                                            &f.name,
                                            *span,
                                            format!(
                                                "HttpRouter.route_fn expects 3 arguments (method, path, handler_fn), got {}",
                                                args.len()
                                            ),
                                            vec![],
                                        );
                                        return TypeExpr::Unit;
                                    }
                                    self.check_expr(
                                        &args[0].expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::Str),
                                        in_contract,
                                    );
                                    self.check_expr(
                                        &args[1].expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&TypeExpr::Str),
                                        in_contract,
                                    );
                                    match &args[2].expr {
                                        Expr::Var(hname, hspan) => {
                                            if let Some(hf) = self.fns.get(hname).cloned() {
                                                let sig_ok = hf.params.len() == 2
                                                    && hf.params[0].ty == TypeExpr::Str
                                                    && hf.params[1].ty == TypeExpr::Str
                                                    && hf.ret_ty == TypeExpr::Str;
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
                                    return TypeExpr::Unit;
                                }
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                                return match method.as_str() {
                                    "route" | "route_method" | "__drop" => TypeExpr::Unit,
                                    "serve" | "serve_async" => TypeExpr::U64,
                                    _ => {
                                        self.error(
                                            "UNKNOWN_METHOD",
                                            &f.name,
                                            *span,
                                            format!("HttpRouter has no method '{}'", method),
                                            vec![],
                                        );
                                        TypeExpr::Unit
                                    }
                                };
                            }
                            // Trait-bounded generic type parameter method call (`fn f<T: Area>(x: T) { x.area() }`)
                            if let TypeExpr::Named(ref tp) = vinfo.ty {
                                if self.active_type_params.contains(tp) {
                                    let bounds = self
                                        .active_type_bounds
                                        .get(tp)
                                        .cloned()
                                        .unwrap_or_default();
                                    let mut found_sig = None;
                                    for tr_name in &bounds {
                                        if let Some(tr_def) = self.traits.get(tr_name) {
                                            if let Some(msig) =
                                                tr_def.methods.iter().find(|m| m.name == *method)
                                            {
                                                found_sig = Some(msig.clone());
                                                break;
                                            }
                                        }
                                    }
                                    if let Some(msig) = found_sig {
                                        let mut self_subst = BTreeMap::new();
                                        self_subst.insert(
                                            "Self".to_string(),
                                            TypeExpr::Named(tp.clone()),
                                        );
                                        let expected_params = if msig
                                            .params
                                            .first()
                                            .is_some_and(|p| p.name == "self")
                                        {
                                            &msig.params[1..]
                                        } else {
                                            &msig.params[..]
                                        };
                                        if args.len() != expected_params.len() {
                                            self.error(
                                                "ARG_COUNT_MISMATCH",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "trait method '{}.{}' expects {} arguments, got {}",
                                                    tp,
                                                    method,
                                                    expected_params.len(),
                                                    args.len()
                                                ),
                                                vec![],
                                            );
                                        }
                                        for (arg, param) in args.iter().zip(expected_params.iter())
                                        {
                                            let pty = subst_type_expr(&param.ty, &self_subst);
                                            let aty = self.check_expr(
                                                &arg.expr,
                                                f,
                                                active_tier,
                                                env,
                                                Some(&pty),
                                                in_contract,
                                            );
                                            if !self.type_assignable(&aty, &pty) {
                                                self.error(
                                                    "TYPE_MISMATCH",
                                                    &f.name,
                                                    arg.span,
                                                    format!(
                                                        "argument '{}' expects {}, found {}",
                                                        param.name,
                                                        pty.display(),
                                                        aty.display()
                                                    ),
                                                    vec![],
                                                );
                                            }
                                        }
                                        return subst_type_expr(&msig.ret_ty, &self_subst);
                                    } else {
                                        self.error(
                                            "TRAIT_BOUND_MISSING_METHOD",
                                            &f.name,
                                            *span,
                                            format!(
                                                "type parameter '{}' has no trait bound providing method '{}'",
                                                tp, method
                                            ),
                                            vec![format!(
                                                "add a trait bound `fn {}<{}: SomeTrait>(...)` defining `{}`",
                                                f.name, tp, method
                                            )],
                                        );
                                        return TypeExpr::Unit;
                                    }
                                }
                            }
                            let receiver_named = match &vinfo.ty {
                                TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
                                _ => None,
                            };
                            if let Some(ref tname) = receiver_named {
                                if let Some(mf) = self
                                    .impl_methods
                                    .get(&(tname.clone(), method.clone()))
                                    .cloned()
                                {
                                    for eff in &mf.uses {
                                        if !f.uses.contains(eff)
                                            && !self.handled_effects.contains(eff)
                                        {
                                            self.error(
                                                "UNDECLARED_EFFECT",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "calling '{}.{}' requires effect '{}'",
                                                    tname, method, eff
                                                ),
                                                vec![],
                                            );
                                        }
                                    }
                                    let expected_params =
                                        if mf.params.first().is_some_and(|p| p.name == "self") {
                                            &mf.params[1..]
                                        } else {
                                            &mf.params[..]
                                        };
                                    if args.len() != expected_params.len() {
                                        self.error(
                                            "ARG_COUNT_MISMATCH",
                                            &f.name,
                                            *span,
                                            format!(
                                                "method '{}.{}' expects {} arguments, got {}",
                                                tname,
                                                method,
                                                expected_params.len(),
                                                args.len()
                                            ),
                                            vec![],
                                        );
                                    }
                                    for (arg, param) in args.iter().zip(expected_params.iter()) {
                                        let aty = self.check_expr(
                                            &arg.expr,
                                            f,
                                            active_tier,
                                            env,
                                            Some(&param.ty),
                                            in_contract,
                                        );
                                        if !self.type_assignable(&aty, &param.ty) {
                                            self.error(
                                                "TYPE_MISMATCH",
                                                &f.name,
                                                arg.span,
                                                format!(
                                                    "argument '{}' expects {}, found {}",
                                                    param.name,
                                                    param.ty.display(),
                                                    aty.display()
                                                ),
                                                vec![],
                                            );
                                        }
                                    }
                                    return mf.ret_ty.clone();
                                }
                            }
                        }
                        if let Some(eff_def) = self.effects.get(other).cloned() {
                            self.require_effect(other, f, *span);
                            if let Some(op) = eff_def.ops.iter().find(|o| o.name == *method) {
                                if args.len() != op.params.len() {
                                    self.error(
                                        "ARG_COUNT_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "effect op '{}.{}' expects {} arguments, got {}",
                                            other,
                                            method,
                                            op.params.len(),
                                            args.len()
                                        ),
                                        vec![],
                                    );
                                }
                                for (arg, param) in args.iter().zip(op.params.iter()) {
                                    let aty = self.check_expr(
                                        &arg.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&param.ty),
                                        in_contract,
                                    );
                                    if !self.type_assignable(&aty, &param.ty) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            arg.span,
                                            format!(
                                                "effect op '{}.{}' parameter '{}' expects {}, found {}",
                                                other,
                                                method,
                                                param.name,
                                                param.ty.display(),
                                                aty.display()
                                            ),
                                            vec![],
                                        );
                                    }
                                }
                                op.ret_ty.clone()
                            } else {
                                self.error(
                                    "UNKNOWN_EFFECT_OP",
                                    &f.name,
                                    *span,
                                    format!("effect '{}' has no operation '{}'", other, method),
                                    vec![],
                                );
                                TypeExpr::Unit
                            }
                        } else if self.tables.contains_key(other) {
                            self.check_effect_and_tier_for_table(other, f, active_tier, *span);
                            let is_col_op = matches!(
                                method.as_str(),
                                "sum"
                                    | "add_all"
                                    | "map_gpu"
                                    | "map_reduce_sum_gpu"
                                    | "gpu_apply"
                                    | "gpu_apply2"
                            );
                            for (aidx, a) in args.iter().enumerate() {
                                if is_col_op && (aidx == 0 || (method == "gpu_apply2" && aidx == 1))
                                {
                                    if let Expr::Var(col_name, cspan) = &a.expr {
                                        let _ = self
                                            .lookup_table_field(other, col_name, &f.name, *cspan);
                                        continue;
                                    }
                                }
                                if (method == "gpu_apply" && aidx == 1)
                                    || (method == "gpu_apply2" && aidx == 2)
                                {
                                    if let Expr::Var(gpu_fn_name, gspan) = &a.expr {
                                        if let Some(gfn) = self.fns.get(gpu_fn_name).cloned() {
                                            if gfn.tier != Tier::Gpu {
                                                self.error(
                                                    "GPU_FN_REQUIRED",
                                                    &f.name,
                                                    *gspan,
                                                    format!(
                                                        "gpu_apply requires a `@gpu fn`, but '{}' is {}",
                                                        gpu_fn_name,
                                                        gfn.tier.as_str()
                                                    ),
                                                    vec![format!("annotate `{}` with `@gpu`", gpu_fn_name)],
                                                );
                                            }
                                            if !gfn.uses.is_empty() {
                                                self.error(
                                                    "GPU_FN_IMPURE",
                                                    &f.name,
                                                    *gspan,
                                                    format!(
                                                        "@gpu fn '{}' must be pure (cannot declare `uses {{ ... }}`)",
                                                        gpu_fn_name
                                                    ),
                                                    vec!["remove side effects from @gpu kernel function".into()],
                                                );
                                            }
                                        } else {
                                            self.error(
                                                "UNKNOWN_FUNCTION",
                                                &f.name,
                                                *gspan,
                                                format!(
                                                    "undefined @gpu function '{}'",
                                                    gpu_fn_name
                                                ),
                                                vec![],
                                            );
                                        }
                                        continue;
                                    }
                                }
                                let aty = self.check_expr(
                                    &a.expr,
                                    f,
                                    active_tier,
                                    env,
                                    None,
                                    in_contract,
                                );
                                if aty.is_tainted() {
                                    self.error(
                                        "INFO_FLOW_TAINTED_SINK",
                                        &f.name,
                                        a.span,
                                        format!(
                                            "cannot pass Tainted value ({}) into table '{}.{}'",
                                            aty.display(),
                                            other,
                                            method
                                        ),
                                        vec!["sanitize untrusted input first".into()],
                                    );
                                }
                            }
                            match method.as_str() {
                                "insert" => TypeExpr::Key(other.into()),
                                "len" | "sum" | "map_reduce_sum_gpu" => TypeExpr::U64,
                                "exists" => TypeExpr::Bool,
                                "reserve" | "fill_seq" | "add_all" | "map_gpu" | "gpu_apply"
                                | "clear" => TypeExpr::Unit,
                                _ => TypeExpr::Unit,
                            }
                        } else if other.starts_with("Vec<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            let inner = &other[4..other.len() - 1];
                            if inner == "u64" {
                                TypeExpr::Named("Vec".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else if other.starts_with("Channel<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            let inner = &other[8..other.len() - 1];
                            if inner == "u64" {
                                TypeExpr::Named("Channel".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else if other.starts_with("Map<")
                            && other.ends_with('>')
                            && method == "new"
                        {
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            if other == "Map<u64,u64>" {
                                TypeExpr::Named("Map".into())
                            } else {
                                TypeExpr::Named(other.to_string())
                            }
                        } else {
                            self.error(
                                "UNKNOWN_RECEIVER",
                                &f.name,
                                *span,
                                format!("unknown effect or table '{}.{}'", other, method),
                                vec![],
                            );
                            TypeExpr::Unit
                        }
                    }
                }
            }
            Expr::Declassify { expr: inner, .. } => {
                let ity = self.check_expr(inner, f, active_tier, env, None, in_contract);
                match ity {
                    TypeExpr::Secret(_, t) => *t,
                    other => other,
                }
            }
            Expr::Sanitize { expr: inner, .. } => {
                let ity = self.check_expr(inner, f, active_tier, env, None, in_contract);
                match ity {
                    TypeExpr::Tainted(t) => *t,
                    other => other,
                }
            }
            Expr::TierRpc { tier, body, span } => {
                let rty = self.check_block(body, f, *tier, &mut env.clone(), expected);
                if active_tier == Tier::Client && *tier == Tier::Server && rty.is_secret() {
                    self.error(
                        "TIER_SECRET_CROSSING",
                        &f.name,
                        *span,
                        format!(
                            "@server RPC boundary cannot return Secret value ({}) to @client without `audit declassify(...)`",
                            rty.display()
                        ),
                        vec!["return a non-secret projection or explicitly call `audit declassify(...)`".into()],
                    );
                }
                rty
            }
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => {
                let sty = self.check_expr(scrutinee, f, active_tier, env, None, in_contract);
                let mut arm_ty = None;
                let mut covered_variants: BTreeSet<String> = BTreeSet::new();
                let mut has_wildcard = false;
                for arm in arms {
                    let mut arm_env = env.clone();
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            if arm.guard.is_none() {
                                has_wildcard = true;
                            }
                        }
                        Pattern::Bind(bname) => {
                            if arm.guard.is_none() {
                                has_wildcard = true;
                            }
                            arm_env.insert(
                                bname.clone(),
                                VarInfo {
                                    ty: sty.clone(),
                                    mutable: false,
                                    linear: false,
                                    owned: true,
                                    moved: false,
                                    moved_line: None,
                                },
                            );
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            if arm.guard.is_none() {
                                covered_variants.insert(variant.clone());
                            }
                            if let Some(bname) = bind {
                                arm_env.insert(
                                    bname.clone(),
                                    VarInfo {
                                        ty: TypeExpr::Typestate(typestate.clone(), variant.clone()),
                                        mutable: false,
                                        linear: false,
                                        owned: true,
                                        moved: false,
                                        moved_line: None,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                    if let Some(ref g) = arm.guard {
                        let gty = self.check_expr(
                            g,
                            f,
                            active_tier,
                            &mut arm_env,
                            Some(&TypeExpr::Bool),
                            in_contract,
                        );
                        if gty != TypeExpr::Bool {
                            self.error(
                                "COND_NOT_BOOL",
                                &f.name,
                                g.span(),
                                format!("match guard must be bool, found {}", gty.display()),
                                vec![],
                            );
                        }
                    }
                    let t = self.check_expr(
                        &arm.body,
                        f,
                        active_tier,
                        &mut arm_env,
                        expected,
                        in_contract,
                    );
                    if arm_ty.is_none() {
                        arm_ty = Some(t);
                    }
                }
                // Exhaustiveness check for `enum` sum types!
                if !has_wildcard {
                    let enum_name = match &sty {
                        TypeExpr::Named(n) => Some(n.as_str()),
                        TypeExpr::Typestate(n, _) => Some(n.as_str()),
                        _ => None,
                    };
                    if let Some(ename) = enum_name {
                        if let Some(ts_def) = self.typestates.get(ename) {
                            if !ts_def.is_linear {
                                let missing: Vec<String> = ts_def
                                    .variants
                                    .iter()
                                    .filter(|v| !covered_variants.contains(&v.name))
                                    .map(|v| format!("{}.{}", ename, v.name))
                                    .collect();
                                if !missing.is_empty() {
                                    self.error(
                                        "MATCH_NON_EXHAUSTIVE",
                                        &f.name,
                                        *span,
                                        format!(
                                            "non-exhaustive match on enum '{}': missing variants [{}]",
                                            ename,
                                            missing.join(", ")
                                        ),
                                        vec!["add arms for all missing variants or a `_ => ...` wildcard".into()],
                                    );
                                }
                            }
                        }
                    }
                }
                arm_ty.unwrap_or(TypeExpr::Unit)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let cty = self.check_expr(
                    cond,
                    f,
                    active_tier,
                    env,
                    Some(&TypeExpr::Bool),
                    in_contract,
                );
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("if condition must be bool, found {}", cty.display()),
                        vec![],
                    );
                }
                let t1 = self.check_block(then_blk, f, active_tier, &mut env.clone(), expected);
                let _t2 = self.check_block(else_blk, f, active_tier, &mut env.clone(), expected);
                t1
            }
            Expr::Handle {
                body,
                effect,
                arms,
                span,
            } => {
                if let Some(eff_def) = self.effects.get(effect).cloned() {
                    let handled_ops: BTreeSet<String> =
                        arms.iter().map(|a| a.op_name.clone()).collect();
                    let missing: Vec<String> = eff_def
                        .ops
                        .iter()
                        .filter(|o| !handled_ops.contains(&o.name))
                        .map(|o| o.name.clone())
                        .collect();
                    if !missing.is_empty() {
                        self.error(
                            "EFFECT_HANDLER_NON_EXHAUSTIVE",
                            &f.name,
                            *span,
                            format!(
                                "handler for effect '{}' is missing operations: [{}]",
                                effect,
                                missing.join(", ")
                            ),
                            vec!["handle every operation declared in the effect".into()],
                        );
                    }
                    for arm in arms {
                        if let Some(op) = eff_def.ops.iter().find(|o| o.name == arm.op_name) {
                            let mut arm_env = env.clone();
                            for (pname, op_param) in arm.params.iter().zip(op.params.iter()) {
                                arm_env.insert(
                                    pname.clone(),
                                    VarInfo {
                                        ty: op_param.ty.clone(),
                                        mutable: false,
                                        linear: false,
                                        owned: true,
                                        moved: false,
                                        moved_line: None,
                                    },
                                );
                            }
                            let aty = self.check_expr(
                                &arm.body,
                                f,
                                active_tier,
                                &mut arm_env,
                                Some(&op.ret_ty),
                                in_contract,
                            );
                            if !self.type_assignable(&aty, &op.ret_ty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    arm.span,
                                    format!(
                                        "handler arm '{}.{}' must return {}, found {}",
                                        effect,
                                        arm.op_name,
                                        op.ret_ty.display(),
                                        aty.display()
                                    ),
                                    vec![],
                                );
                            }
                        } else {
                            self.error(
                                "UNKNOWN_EFFECT_OP",
                                &f.name,
                                arm.span,
                                format!(
                                    "handler arm '{}' is not an operation of effect '{}'",
                                    arm.op_name, effect
                                ),
                                vec![],
                            );
                        }
                    }
                } else {
                    self.error(
                        "UNKNOWN_EFFECT",
                        &f.name,
                        *span,
                        format!("cannot handle unknown effect '{}'", effect),
                        vec![],
                    );
                }
                self.handled_effects.push(effect.clone());
                let res_ty = self.check_expr(body, f, active_tier, env, expected, in_contract);
                self.handled_effects.pop();
                res_ty
            }
            Expr::Closure { params, body, .. } => {
                let mut cenv = env.clone();
                for p in params {
                    cenv.insert(
                        p.clone(),
                        VarInfo {
                            ty: TypeExpr::U64,
                            mutable: false,
                            linear: false,
                            owned: true,
                            moved: false,
                            moved_line: None,
                        },
                    );
                }
                let ret_ty = self.check_expr(body, f, active_tier, &mut cenv, None, in_contract);
                TypeExpr::Named(format!("__Closure<{}|{}>", params.len(), ret_ty.display()))
            }
            Expr::Comptime { expr: inner, .. } => {
                let pure_fn = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    name: f.name.clone(),
                    type_params: f.type_params.clone(),
                    type_bounds: f.type_bounds.clone(),
                    params: Vec::new(),
                    ret_ty: f.ret_ty.clone(),
                    uses: Vec::new(),
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: Vec::new(),
                        tail: None,
                        span: f.span,
                    },
                    span: f.span,
                };
                let saved_handled = std::mem::take(&mut self.handled_effects);
                let prev_diag = self.diagnostics.len();
                let ty = self.check_expr(
                    inner,
                    &pure_fn,
                    Tier::Shared,
                    &mut env.clone(),
                    expected,
                    false,
                );
                self.handled_effects = saved_handled;
                for d in &mut self.diagnostics[prev_diag..] {
                    if d.code == "UNDECLARED_EFFECT" {
                        d.code = "COMPTIME_IMPURE".into();
                        d.message = format!(
                            "comptime(...) must be pure (cannot invoke side effects at compile time): {}",
                            d.message
                        );
                    }
                }
                ty
            }
            Expr::Try { expr: inner, .. } => {
                self.check_expr(inner, f, active_tier, env, expected, in_contract)
            }
            Expr::FormatStr { parts, span } => {
                let mut any_tainted = false;
                for p in parts {
                    if let FormatPart::Expr(pe) = p {
                        let pty = self.check_expr(pe, f, active_tier, env, None, in_contract);
                        if pty.is_secret() {
                            self.error(
                                "INFO_FLOW_SECRET_LEAK",
                                &f.name,
                                *span,
                                format!(
                                    "cannot interpolate Secret value ({}) into format string without `audit declassify(...)`",
                                    pty.display()
                                ),
                                vec![],
                            );
                        }
                        if pty.is_tainted() {
                            any_tainted = true;
                        }
                    }
                }
                if any_tainted {
                    TypeExpr::Tainted(Box::new(TypeExpr::Str))
                } else {
                    TypeExpr::Str
                }
            }
            Expr::VecLit { elems, .. } => {
                let mut elem_ty: Option<TypeExpr> = None;
                for el in elems {
                    let t = self.check_expr(el, f, active_tier, env, None, in_contract);
                    if elem_ty.is_none() {
                        elem_ty = Some(t);
                    }
                }
                match elem_ty {
                    Some(TypeExpr::F64) => TypeExpr::Named("Vec<f64>".into()),
                    Some(TypeExpr::Str) => TypeExpr::Named("Vec<str>".into()),
                    Some(TypeExpr::Named(ref s)) if self.structs.contains_key(s) => {
                        TypeExpr::Named(format!("Vec<{}>", s))
                    }
                    _ => {
                        if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Vec<") && n.ends_with('>') {
                                return TypeExpr::Named(n.clone());
                            }
                        }
                        TypeExpr::Named("Vec".into())
                    }
                }
            }
        }
    }

    fn expr_arena_depth(&self, e: &Expr) -> usize {
        match e {
            Expr::Var(n, _) => self.arena_vars.get(n).copied().unwrap_or(0),
            Expr::FormatStr { .. } | Expr::VecLit { .. } => self.arena_depth,
            Expr::MethodCall {
                receiver, method, ..
            } => {
                if matches!(
                    receiver.as_str(),
                    "Vec"
                        | "Map"
                        | "StrMap"
                        | "Tensor"
                        | "KvCache"
                        | "HttpRouter"
                        | "Gguf"
                        | "Tokenizer"
                        | "JsonDoc"
                ) || (receiver == "Str" && method == "concat")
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

    fn check_spawn_race_freedom(
        &mut self,
        blk: &Block,
        outer_vars: &BTreeSet<String>,
        inner_vars: &mut BTreeSet<String>,
        taken_outer: &mut BTreeSet<String>,
        env: &BTreeMap<String, VarInfo>,
        fn_name: &str,
    ) {
        for s in &blk.stmts {
            match s {
                Stmt::Let { name, value, .. } => {
                    self.check_spawn_expr_races(
                        value,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    inner_vars.insert(name.clone());
                }
                Stmt::Assign {
                    target,
                    value,
                    span,
                    ..
                } => {
                    self.check_spawn_expr_races(
                        value,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    match target {
                        LValue::Var(v, _)
                        | LValue::Field { base: v, .. }
                        | LValue::Index { base: v, .. } => {
                            if let LValue::Index { index, .. } = target {
                                self.check_spawn_expr_races(
                                    index,
                                    outer_vars,
                                    inner_vars,
                                    taken_outer,
                                    env,
                                    fn_name,
                                );
                            }
                            if outer_vars.contains(v) && !inner_vars.contains(v) {
                                self.error(
                                    "DATA_RACE_SPAWN_SHARED_MUT",
                                    fn_name,
                                    *span,
                                    format!(
                                        "spawn block cannot mutate captured outer variable '{}' (compile-time data race rejected!)",
                                        v
                                    ),
                                    vec!["communicate between spawned tasks via a thread-safe `Channel` instead".into()],
                                );
                            }
                        }
                        LValue::TableField { table, .. } => {
                            self.error(
                                "DATA_RACE_SPAWN_SHARED_MUT",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot mutate shared table '{}' directly (use Channel or par_for)",
                                    table
                                ),
                                vec![],
                            );
                        }
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.check_spawn_expr_races(
                        cond,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    self.check_spawn_race_freedom(
                        then_blk,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
                    );
                    if let Some(eb) = else_blk {
                        self.check_spawn_race_freedom(
                            eb,
                            outer_vars,
                            &mut inner_vars.clone(),
                            taken_outer,
                            env,
                            fn_name,
                        );
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.check_spawn_expr_races(
                        cond,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::ForRange { var, body, .. } | Stmt::ParFor { var, body, .. } => {
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut iv,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    self.check_spawn_expr_races(
                        iter,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut iv,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => {
                    self.check_spawn_race_freedom(
                        body,
                        outer_vars,
                        &mut inner_vars.clone(),
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.check_spawn_expr_races(
                        expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.check_spawn_expr_races(
                        v,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
                _ => {}
            }
        }
        if let Some(t) = &blk.tail {
            self.check_spawn_expr_races(t, outer_vars, inner_vars, taken_outer, env, fn_name);
        }
    }

    fn check_spawn_expr_races(
        &mut self,
        e: &Expr,
        outer_vars: &BTreeSet<String>,
        inner_vars: &BTreeSet<String>,
        taken_outer: &mut BTreeSet<String>,
        env: &BTreeMap<String, VarInfo>,
        fn_name: &str,
    ) {
        match e {
            Expr::Var(v, span) => {
                if outer_vars.contains(v) && !inner_vars.contains(v) {
                    if let Some(vi) = env.get(v) {
                        if is_non_channel_owned_handle_ty(&vi.ty) {
                            self.error(
                                "CONCURRENT_SHARED_OWNED_HANDLE",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot borrow parent-owned heap handle '{}' ({}) across threads without ownership transfer",
                                    v,
                                    vi.ty.display()
                                ),
                                vec![format!(
                                    "transfer ownership with `take {}` or send `take {}` over a `Channel<{}>`",
                                    v,
                                    v,
                                    vi.ty.display()
                                )],
                            );
                        }
                    }
                }
            }
            Expr::TableIndex { table, key, span } => {
                if outer_vars.contains(table) && !inner_vars.contains(table) {
                    if let Some(vi) = env.get(table) {
                        if is_non_channel_owned_handle_ty(&vi.ty) {
                            self.error(
                                "CONCURRENT_SHARED_OWNED_HANDLE",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot index parent-owned collection '{}' ({}) across threads",
                                    table,
                                    vi.ty.display()
                                ),
                                vec![format!(
                                    "send `take {}` over a `Channel<{}>` instead",
                                    table,
                                    vi.ty.display()
                                )],
                            );
                        }
                    }
                }
                self.check_spawn_expr_races(key, outer_vars, inner_vars, taken_outer, env, fn_name);
            }
            Expr::Call { args, .. } => {
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                self.error(
                                    "DATA_RACE_SPAWN_SHARED_MUT",
                                    fn_name,
                                    a.span,
                                    format!(
                                        "spawn block cannot pass outer variable '{}' as `mut` across threads",
                                        root
                                    ),
                                    vec!["use `Channel` for race-free message passing".into()],
                                );
                            }
                        }
                    }
                    if a.mode == ParamMode::Take {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                if let Some(vi) = env.get(&root) {
                                    if !vi.owned && is_non_channel_owned_handle_ty(&vi.ty) {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            fn_name,
                                            a.span,
                                            format!(
                                                "spawn block cannot `take {}` because '{}' is only borrowed in enclosing function",
                                                root, root
                                            ),
                                            vec![],
                                        );
                                    } else if is_non_channel_owned_handle_ty(&vi.ty) {
                                        taken_outer.insert(root);
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    self.check_spawn_expr_races(
                        &a.expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if outer_vars.contains(receiver) && !inner_vars.contains(receiver) {
                    let is_chan = env
                        .get(receiver)
                        .is_some_and(|v| matches!(&v.ty, TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some()));
                    if !is_chan {
                        if matches!(method.as_str(), "push" | "pop" | "set" | "remove") {
                            self.error(
                                "DATA_RACE_SPAWN_SHARED_MUT",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot mutate outer non-sync collection '{}.{}' across threads",
                                    receiver, method
                                ),
                                vec!["send updates over a `Channel` instead".into()],
                            );
                        } else if env
                            .get(receiver)
                            .is_some_and(|v| is_non_channel_owned_handle_ty(&v.ty))
                        {
                            self.error(
                                "CONCURRENT_SHARED_OWNED_HANDLE",
                                fn_name,
                                *span,
                                format!(
                                    "spawn block cannot call '{}.{}' on parent-owned heap handle across threads without `take` ownership transfer",
                                    receiver, method
                                ),
                                vec![format!(
                                    "move '{}' into a `Channel` via `ch.send(take {})` or into a `take` function",
                                    receiver, receiver
                                )],
                            );
                        }
                    }
                }
                for a in args {
                    if a.mode == ParamMode::Take {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                if let Some(vi) = env.get(&root) {
                                    if !vi.owned && is_non_channel_owned_handle_ty(&vi.ty) {
                                        self.error(
                                            "MVS_MOVE_FROM_BORROW",
                                            fn_name,
                                            a.span,
                                            format!(
                                                "spawn block cannot `take {}` because '{}' is only borrowed in enclosing function",
                                                root, root
                                            ),
                                            vec![],
                                        );
                                    } else if is_non_channel_owned_handle_ty(&vi.ty) {
                                        taken_outer.insert(root);
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    self.check_spawn_expr_races(
                        &a.expr,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.check_spawn_expr_races(lhs, outer_vars, inner_vars, taken_outer, env, fn_name);
                self.check_spawn_expr_races(rhs, outer_vars, inner_vars, taken_outer, env, fn_name);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => {
                self.check_spawn_expr_races(
                    expr,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, fe) in fields {
                    self.check_spawn_expr_races(
                        fe,
                        outer_vars,
                        inner_vars,
                        taken_outer,
                        env,
                        fn_name,
                    );
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.check_spawn_expr_races(
                    cond,
                    outer_vars,
                    inner_vars,
                    taken_outer,
                    env,
                    fn_name,
                );
                self.check_spawn_race_freedom(
                    then_blk,
                    outer_vars,
                    &mut inner_vars.clone(),
                    taken_outer,
                    env,
                    fn_name,
                );
                self.check_spawn_race_freedom(
                    else_blk,
                    outer_vars,
                    &mut inner_vars.clone(),
                    taken_outer,
                    env,
                    fn_name,
                );
            }
            _ => {}
        }
    }

    fn check_par_for_race_freedom(
        &mut self,
        blk: &Block,
        loop_var: &str,
        outer_vars: &BTreeSet<String>,
        inner_vars: &mut BTreeSet<String>,
        fn_name: &str,
    ) {
        for s in &blk.stmts {
            match s {
                Stmt::Let { name, value, .. } => {
                    self.check_par_for_expr_races(value, outer_vars, inner_vars, fn_name);
                    inner_vars.insert(name.clone());
                }
                Stmt::Assign {
                    target,
                    value,
                    span,
                    ..
                } => {
                    self.check_par_for_expr_races(value, outer_vars, inner_vars, fn_name);
                    match target {
                        LValue::Var(v, _)
                        | LValue::Field { base: v, .. }
                        | LValue::Index { base: v, .. } => {
                            if let LValue::Index { index, .. } = target {
                                self.check_par_for_expr_races(
                                    index, outer_vars, inner_vars, fn_name,
                                );
                            }
                            if outer_vars.contains(v) && !inner_vars.contains(v) {
                                self.error(
                                    "DATA_RACE_SHARED_MUT",
                                    fn_name,
                                    *span,
                                    format!(
                                        "par_for cannot mutate outer variable '{}' across parallel threads (compile-time data race rejected!)",
                                        v
                                    ),
                                    vec![format!(
                                        "write per-lane outputs to `Table[{}].col` or use `Table.sum(col)` after `par_for`",
                                        loop_var
                                    )],
                                );
                            }
                        }
                        LValue::TableField { table, key, .. } => {
                            let disjoint = matches!(key.as_ref(), Expr::Var(v, _) if v == loop_var);
                            if !disjoint {
                                self.error(
                                    "DATA_RACE_TABLE_ALIAS",
                                    fn_name,
                                    *span,
                                    format!(
                                        "par_for table write on '{}' must index strictly by loop variable '{}' to guarantee disjoint lanes",
                                        table, loop_var
                                    ),
                                    vec![format!("index `{table}[{loop_var}].col` instead")],
                                );
                            }
                        }
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.check_par_for_expr_races(cond, outer_vars, inner_vars, fn_name);
                    self.check_par_for_race_freedom(
                        then_blk,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                    if let Some(eb) = else_blk {
                        self.check_par_for_race_freedom(
                            eb,
                            loop_var,
                            outer_vars,
                            &mut inner_vars.clone(),
                            fn_name,
                        );
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.check_par_for_expr_races(cond, outer_vars, inner_vars, fn_name);
                    self.check_par_for_race_freedom(
                        body,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                }
                Stmt::ForRange { var, body, .. } | Stmt::ParFor { var, body, .. } => {
                    let mut iv = inner_vars.clone();
                    iv.insert(var.clone());
                    self.check_par_for_race_freedom(body, loop_var, outer_vars, &mut iv, fn_name);
                }
                Stmt::Parallel { body, .. } => {
                    self.check_par_for_race_freedom(
                        body,
                        loop_var,
                        outer_vars,
                        &mut inner_vars.clone(),
                        fn_name,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.check_par_for_expr_races(expr, outer_vars, inner_vars, fn_name);
                }
                Stmt::Return { value: Some(v), .. } => {
                    self.check_par_for_expr_races(v, outer_vars, inner_vars, fn_name);
                }
                _ => {}
            }
        }
    }

    fn check_par_for_expr_races(
        &mut self,
        e: &Expr,
        outer_vars: &BTreeSet<String>,
        inner_vars: &BTreeSet<String>,
        fn_name: &str,
    ) {
        match e {
            Expr::Call { args, .. } => {
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            if outer_vars.contains(&root) && !inner_vars.contains(&root) {
                                self.error(
                                    "DATA_RACE_SHARED_MUT",
                                    fn_name,
                                    a.span,
                                    format!(
                                        "par_for cannot pass outer variable '{}' as `mut` across parallel threads",
                                        root
                                    ),
                                    vec![],
                                );
                            }
                        }
                    }
                    self.check_par_for_expr_races(&a.expr, outer_vars, inner_vars, fn_name);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if self.tables.contains_key(receiver)
                    && matches!(
                        method.as_str(),
                        "insert"
                            | "fill_seq"
                            | "add_all"
                            | "map_gpu"
                            | "map_reduce_sum_gpu"
                            | "gpu_apply"
                    )
                {
                    self.error(
                        "DATA_RACE_TABLE_ALIAS",
                        fn_name,
                        *span,
                        format!(
                            "par_for cannot invoke whole-table mutator '{}.{}' inside parallel loop",
                            receiver, method
                        ),
                        vec![],
                    );
                }
                for a in args {
                    self.check_par_for_expr_races(&a.expr, outer_vars, inner_vars, fn_name);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.check_par_for_expr_races(lhs, outer_vars, inner_vars, fn_name);
                self.check_par_for_expr_races(rhs, outer_vars, inner_vars, fn_name);
            }
            Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
                self.check_par_for_expr_races(expr, outer_vars, inner_vars, fn_name);
            }
            _ => {}
        }
    }

    fn collect_stmt_rw(
        &self,
        s: &Stmt,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
    ) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.collect_expr_rw(value, writes, reads);
                writes.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_expr_rw(value, writes, reads);
                match target {
                    LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                        writes.insert(v.clone());
                    }
                    LValue::Index { base: v, index, .. } => {
                        writes.insert(v.clone());
                        self.collect_expr_rw(index, writes, reads);
                    }
                    LValue::TableField { table, key, .. } => {
                        writes.insert(format!("table:{}", table));
                        self.collect_expr_rw(key, writes, reads);
                    }
                }
            }
            Stmt::ExprStmt { expr, .. } => self.collect_expr_rw(expr, writes, reads),
            Stmt::Return { value: Some(v), .. } => self.collect_expr_rw(v, writes, reads),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.collect_expr_rw(cond, writes, reads);
                for st in &then_blk.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
                if let Some(eb) = else_blk {
                    for st in &eb.stmts {
                        self.collect_stmt_rw(st, writes, reads);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                self.collect_expr_rw(cond, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                self.collect_expr_rw(start, writes, reads);
                self.collect_expr_rw(end, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::ForIn { iter, body, .. } => {
                self.collect_expr_rw(iter, writes, reads);
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            Stmt::Parallel { body, .. } => {
                for st in &body.stmts {
                    self.collect_stmt_rw(st, writes, reads);
                }
            }
            _ => {}
        }
    }

    fn collect_expr_rw(
        &self,
        e: &Expr,
        writes: &mut BTreeSet<String>,
        reads: &mut BTreeSet<String>,
    ) {
        match e {
            Expr::Var(v, _) => {
                reads.insert(v.clone());
            }
            Expr::TableIndex { table, key, .. } => {
                reads.insert(format!("table:{}", table));
                self.collect_expr_rw(key, writes, reads);
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                if self.tables.contains_key(receiver) {
                    if matches!(
                        method.as_str(),
                        "insert"
                            | "fill_seq"
                            | "add_all"
                            | "map_gpu"
                            | "map_reduce_sum_gpu"
                            | "gpu_apply"
                    ) {
                        writes.insert(format!("table:{}", receiver));
                    } else {
                        reads.insert(format!("table:{}", receiver));
                    }
                } else if matches!(method.as_str(), "push" | "pop" | "set" | "remove") {
                    writes.insert(receiver.clone());
                } else {
                    reads.insert(receiver.clone());
                }
                for a in args {
                    self.collect_expr_rw(&a.expr, writes, reads);
                }
            }
            Expr::Call { callee, args, .. } => {
                if let Some(fdef) = self.fns.get(callee) {
                    for u in &fdef.uses {
                        if self.tables.contains_key(u) {
                            writes.insert(format!("table:{}", u));
                        }
                    }
                }
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(root) = expr_root_var(&a.expr) {
                            writes.insert(root);
                        }
                    }
                    self.collect_expr_rw(&a.expr, writes, reads);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.collect_expr_rw(lhs, writes, reads);
                self.collect_expr_rw(rhs, writes, reads);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. } => self.collect_expr_rw(expr, writes, reads),
            _ => {}
        }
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

fn is_non_channel_owned_handle_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
            is_non_channel_owned_handle_ty(inner)
        }
        TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some() => false,
        _ => is_owned_heap_handle_ty(ty),
    }
}

fn is_owned_heap_handle_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_owned_heap_handle_ty(inner),
        TypeExpr::Named(n) => {
            n.starts_with("Vec<")
                || n.starts_with("Map<")
                || n.starts_with("Channel<")
                || matches!(
                    n.as_str(),
                    "Vec"
                        | "Vec<f64>"
                        | "Vec<str>"
                        | "Map"
                        | "Map<str,u64>"
                        | "StrMap"
                        | "Channel"
                        | "Tensor"
                        | "KvCache"
                        | "HttpRouter"
                        | "Gguf"
                        | "Tokenizer"
                        | "JsonDoc"
                )
        }
        _ => false,
    }
}

fn is_heap_handle_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Str => true,
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_heap_handle_ty(inner),
        TypeExpr::Named(n) => {
            n.starts_with("Vec<")
                || n.starts_with("Map<")
                || n.starts_with("Channel<")
                || matches!(
                    n.as_str(),
                    "Vec"
                        | "Vec<f64>"
                        | "Vec<str>"
                        | "Map"
                        | "Map<str,u64>"
                        | "StrMap"
                        | "Channel"
                        | "Tensor"
                        | "KvCache"
                        | "HttpRouter"
                        | "Gguf"
                        | "Tokenizer"
                        | "JsonDoc"
                )
        }
        _ => false,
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

fn block_always_terminates(b: &Block) -> bool {
    for s in &b.stmts {
        match s {
            Stmt::Return { .. } | Stmt::Fail { .. } => return true,
            Stmt::If {
                then_blk,
                else_blk: Some(eb),
                ..
            } if block_always_terminates(then_blk) && block_always_terminates(eb) => {
                return true;
            }
            _ => {}
        }
    }
    false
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
