use super::*;

#[derive(Clone)]
enum ComptimeCachedLit {
    U64(u64),
    I64(i64),
    Float(u64),
    Bool(bool),
    Str(String),
}

impl ComptimeCachedLit {
    fn into_expr(self, span: Span) -> Expr {
        match self {
            ComptimeCachedLit::U64(n) => Expr::IntLit(n as i128, span),
            ComptimeCachedLit::I64(n) => Expr::i64_const(n, span),
            ComptimeCachedLit::Float(bits) => Expr::FloatLit(bits, span),
            ComptimeCachedLit::Bool(b) => Expr::BoolLit(b, span),
            ComptimeCachedLit::Str(st) => Expr::StrLit(st, span),
        }
    }
}

fn comptime_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<[u8; 32], ComptimeCachedLit>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<[u8; 32], ComptimeCachedLit>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn expr_has_comptime(e: &Expr) -> bool {
    match e {
        Expr::Comptime { .. } => true,
        Expr::Binary { lhs, rhs, .. } => expr_has_comptime(lhs) || expr_has_comptime(rhs),
        Expr::Unary { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => expr_has_comptime(inner),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().any(|a| expr_has_comptime(&a.expr))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_has_comptime(cond) || block_has_comptime(then_blk) || block_has_comptime(else_blk)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_comptime(scrutinee)
                || arms.iter().any(|a| {
                    expr_has_comptime(&a.body) || a.guard.as_ref().is_some_and(expr_has_comptime)
                })
        }
        Expr::FormatStr { parts, .. } => parts.iter().any(|p| match p {
            FormatPart::Expr(ex) => expr_has_comptime(ex),
            FormatPart::Lit(_) => false,
        }),
        Expr::VecLit { elems, .. } => elems.iter().any(expr_has_comptime),
        _ => false,
    }
}

fn block_has_comptime(blk: &Block) -> bool {
    for s in &blk.stmts {
        let found = match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => expr_has_comptime(value),
            Stmt::Return { value: Some(v), .. } => expr_has_comptime(v),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_has_comptime(cond)
                    || block_has_comptime(then_blk)
                    || else_blk.as_ref().is_some_and(block_has_comptime)
            }
            Stmt::While { cond, body, .. } => expr_has_comptime(cond) || block_has_comptime(body),
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => expr_has_comptime(start) || expr_has_comptime(end) || block_has_comptime(body),
            Stmt::ForIn { iter, body, .. } => expr_has_comptime(iter) || block_has_comptime(body),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                block_has_comptime(body)
            }
            _ => false,
        };
        if found {
            return true;
        }
    }
    blk.tail.as_deref().is_some_and(expr_has_comptime)
}

fn module_has_comptime(m: &Module) -> bool {
    m.items.iter().any(|it| match it {
        Item::Fn(f) => block_has_comptime(&f.body),
        Item::Test(t) => block_has_comptime(&t.body),
        _ => false,
    })
}

pub(super) fn eval_comptime_exprs(m: &mut Module, stats: &mut MonoStats) {
    if !module_has_comptime(m) {
        return;
    }
    let mut snapshot = m.clone();
    // Auto-memoize pure single-param functions inside comptime snapshot so `comptime(fib(30))`
    // evaluates in microseconds instead of exponential steps!
    for item in &mut snapshot.items {
        if let Item::Fn(f) = item {
            if f.uses.is_empty()
                && f.fails.is_empty()
                && f.type_params.is_empty()
                && f.params.len() == 1
                && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
            {
                f.memo = true;
            }
        }
    }
    let mod_sig = crate::fmt::format_module(&snapshot);
    for item in &mut m.items {
        match item {
            Item::Fn(f) => fold_comptime_block(&mut f.body, &snapshot, &mod_sig, stats),
            Item::Test(t) => fold_comptime_block(&mut t.body, &snapshot, &mod_sig, stats),
            _ => {}
        }
    }
}

fn fold_comptime_block(blk: &mut Block, snapshot: &Module, mod_sig: &str, stats: &mut MonoStats) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                fold_comptime_expr(value, snapshot, mod_sig, stats)
            }
            Stmt::Return { value: Some(v), .. } => fold_comptime_expr(v, snapshot, mod_sig, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fold_comptime_expr(cond, snapshot, mod_sig, stats);
                fold_comptime_block(then_blk, snapshot, mod_sig, stats);
                if let Some(eb) = else_blk {
                    fold_comptime_block(eb, snapshot, mod_sig, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                fold_comptime_expr(cond, snapshot, mod_sig, stats);
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                fold_comptime_expr(start, snapshot, mod_sig, stats);
                fold_comptime_expr(end, snapshot, mod_sig, stats);
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                fold_comptime_block(body, snapshot, mod_sig, stats);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        fold_comptime_expr(t, snapshot, mod_sig, stats);
    }
}

fn fold_comptime_expr(expr: &mut Expr, snapshot: &Module, mod_sig: &str, stats: &mut MonoStats) {
    if let Expr::Comptime { expr: inner, span } = expr {
        let s = *span;
        let expr_str = crate::fmt::format_expr(inner);
        let key_in = format!("{}\n---EXPR---\n{}", mod_sig, expr_str);
        let cache_key = crate::sha256::sha256_bytes(key_in.as_bytes());
        if let Ok(guard) = comptime_cache().lock() {
            if let Some(hit) = guard.get(&cache_key) {
                *expr = hit.clone().into_expr(s);
                stats.comptime_exprs_folded += 1;
                return;
            }
        }
        // Build a synthetic 0-arg thunk in a cloned module and evaluate via deterministic Interpreter!
        let mut eval_mod = snapshot.clone();
        eval_mod.items.push(Item::Fn(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            is_priv: false,
            origin_module: None,
            name: "__ax_comptime_eval".into(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params: Vec::new(),
            // The expression's type is not known here. `unit` converts nothing, so the value
            // comes back with its own type.
            ret_ty: TypeExpr::Unit,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts: Vec::new(),
                tail: Some(inner.clone()),
                span: s,
            },
            span: s,
        }));
        let mut interp = crate::runtime::Interpreter::new(&eval_mod, 0xC0DE_0001);
        if let Ok(val) = interp.call_fn("__ax_comptime_eval", &mut []) {
            let cached = match val {
                crate::runtime::Value::U64(u) => Some(ComptimeCachedLit::U64(u)),
                crate::runtime::Value::I64(i) => Some(ComptimeCachedLit::I64(i)),
                crate::runtime::Value::F64(f) => Some(ComptimeCachedLit::Float(f.to_bits())),
                crate::runtime::Value::Bool(b) => Some(ComptimeCachedLit::Bool(b)),
                crate::runtime::Value::Str(st) => Some(ComptimeCachedLit::Str(st)),
                _ => None,
            };
            if let Some(c) = cached {
                if let Ok(mut guard) = comptime_cache().lock() {
                    if guard.len() < 2048 {
                        guard.insert(cache_key, c.clone());
                    }
                }
                *expr = c.into_expr(s);
                stats.comptime_exprs_folded += 1;
                return;
            }
        }
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            fold_comptime_expr(lhs, snapshot, mod_sig, stats);
            fold_comptime_expr(rhs, snapshot, mod_sig, stats);
        }
        Expr::Unary { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. } => fold_comptime_expr(inner, snapshot, mod_sig, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                fold_comptime_expr(&mut a.expr, snapshot, mod_sig, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            fold_comptime_expr(cond, snapshot, mod_sig, stats);
            fold_comptime_block(then_blk, snapshot, mod_sig, stats);
            fold_comptime_block(else_blk, snapshot, mod_sig, stats);
        }
        _ => {}
    }
}

// ============================================================================
// PART 0: ZERO-COST Z3 REFINEMENT TYPE LOWERING (AFTER Z3 PROOF!)
// ============================================================================

pub(super) fn lower_refinement_types(m: &mut Module, stats: &mut MonoStats) {
    let alias_map = alias_targets(m);
    if alias_map.is_empty() {
        return;
    }
    stats.refinement_types_lowered = alias_map.len();
    let lowered = |ty: &TypeExpr| subst_alias(ty, &alias_map);
    let lower = |ty: &mut TypeExpr| *ty = lowered(ty);
    let lower_params = |params: &mut Vec<Param>| params.iter_mut().for_each(|p| lower(&mut p.ty));
    let lower_fields = |fs: &mut Vec<FieldDef>| fs.iter_mut().for_each(|f| lower(&mut f.ty));
    let lower_fn = |f: &mut FnDef| {
        lower_params(&mut f.params);
        lower(&mut f.ret_ty);
        subst_block_types(&mut f.body, &lowered);
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => lower_fn(f),
            Item::Impl(im) => im.methods.iter_mut().for_each(lower_fn),
            Item::Test(t) => subst_block_types(&mut t.body, &lowered),
            Item::Struct(s) => lower_fields(&mut s.fields),
            Item::Table(t) => lower_fields(&mut t.fields),
            Item::Typestate(ts) => {
                for v in &mut ts.variants {
                    lower_fields(&mut v.fields);
                }
            }
            Item::ExternFn(f) => {
                lower_params(&mut f.params);
                lower(&mut f.ret_ty);
            }
            Item::Effect(e) => {
                for op in &mut e.ops {
                    lower_params(&mut op.params);
                    lower(&mut op.ret_ty);
                }
            }
            Item::Trait(t) => {
                for method in &mut t.methods {
                    lower_params(&mut method.params);
                    lower(&mut method.ret_ty);
                }
            }
            Item::TypeAlias(_) => {}
        }
    }
}

// ============================================================================
// PART 1: ZERO-COST STATIC ALGEBRAIC EFFECT SPECIALIZATION
