//! Automatic Escape-Analysis → Implicit Scoped Arena Promotion (`auto_arena.rs`).
//!
//! Uses Axiom's static MVS ownership boundaries to identify helper functions whose local
//! `Vec` / `Map` / `StrBuf` allocations provably never escape the function scope (scalar return,
//! no `mut` params, no `take` escapes, bounded scratch allocations, no recursion, no `Mem`/`Arena`
//! instrumentation, and nothing sent, spawned or stored in a table by the function or its
//! callees). Wraps qualifying functions automatically in an implicit `arena { ... }`
//! scope so repeated scratch allocations run in O(1) bump-pointer time with ZERO `malloc`/`free`
//! churn and ZERO user annotations.
//!
//! The scans here find the places where an arena pays off. They do not see that two names can stand
//! for one container, so whether an arena is safe is decided by the check that also judges those in
//! the source (`verify::check::arenas`).

mod scratch;

use crate::ast::*;
use crate::opt::drop_pass::{OwnedKind, kind_from_type_name};
use crate::verify::builtins::TEXT;
use crate::verify::check::unsafe_arenas;
use crate::verify::effects::{CallGraph, collect_block_calls, root_var};
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet};

/// Automatically promote provably non-escaping local container functions AND non-escaping loop
/// iterations (temporary `Str.concat`/`slice`/`trim`/`replace`/`FormatStr` or local scratch
/// containers) to scoped `arena { ... }`. Returns the number of scopes promoted.
pub fn promote_non_escaping_arenas(m: &mut Module) -> usize {
    // An extra scope can change both the allocation counters and the point
    // at which Arena.freed_bytes() increases, even when called indirectly.
    let graph = CallGraph::build(m);
    if module_observes_mem_counters(m, &graph) {
        return 0;
    }

    let has_tables = m.items.iter().any(|it| matches!(it, Item::Table(_)));
    let mut called_in_loop = BTreeSet::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            collect_calls_in_loops(&f.body, false, &mut called_in_loop);
        }
    }

    let tables: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let candidates = function_arenas(m, &graph, &called_in_loop);
    let barriers = graph.arena_barriers(&resource_drops(m));
    let process_loops = |f: &mut FnDef, pass| {
        if f.tier == Tier::Gpu
            || !f.type_params.is_empty()
            || f.memo
            || !f.fails.is_empty()
            || has_tables
        {
            return 0;
        }
        let params = f.params.iter();
        let mut outer_tys = params
            .map(|p| (p.name.clone(), Some(p.ty.clone())))
            .collect();
        process_loop_block(&mut f.body, &mut outer_tys, pass, false)
    };
    let mut promoted = 0usize;
    // The functions with one arena for everything, as they were without it.
    let mut bodies: BTreeMap<String, Block> = BTreeMap::new();
    let mut changed = BTreeSet::new();
    for item in &mut m.items {
        let Item::Fn(f) = item else { continue };
        // `uses` names the tables of the called functions, too.
        let added = if candidates.contains(&f.name)
            && !f.uses.iter().any(|u| tables.contains(u))
            && !has_barrier(&f.body, &barriers)
        {
            bodies.insert(f.name.clone(), f.body.clone());
            wrap_fn_in_auto_arena(f);
            1
        } else {
            process_loops(f, LoopPass::Promote(&barriers))
        };
        if added > 0 {
            changed.insert(f.name.clone());
        }
        promoted += added;
    }
    while promoted > 0 {
        let found = unsafe_arenas(m, &changed);
        let mut removed = 0;
        for item in &mut m.items {
            let Item::Fn(f) = item else { continue };
            let is_unsafe = |span: Span| found.contains(&(f.name.clone(), span.line, span.col));
            if bodies.contains_key(&f.name) && is_unsafe(f.body.span) {
                f.body = bodies.remove(&f.name).expect("just found");
                removed += 1;
                promoted += process_loops(f, LoopPass::Promote(&barriers));
            } else {
                removed += remove_loop_arenas(&mut f.body, &is_unsafe);
            }
        }
        if removed == 0 {
            break;
        }
        promoted -= removed;
    }
    // Only widen the lifetime of an iteration arena after escape verification.
    if promoted > 0 {
        for item in &mut m.items {
            if let Item::Fn(f) = item
                && changed.contains(&f.name)
            {
                process_loops(f, LoopPass::Reuse);
            }
        }
    }
    promoted
}

const DROP_GLUE: &str = "__ax_drop_glue_";

/// Generated glue takes the value it cleans up first. Its declared effects
/// include unrelated destructors, so inspect the actual owned types instead.
fn resource_drops(m: &Module) -> BTreeSet<String> {
    let mut types = None;
    let mut drops = BTreeSet::new();
    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        if f.name.starts_with(DROP_GLUE) {
            if let Some(first) = f.params.first() {
                let types = types.get_or_insert_with(|| DeclaredTypes::of(m));
                let mut resource = false;
                types.each_owned_type(&first.ty, |name, custom| {
                    resource |= custom.is_some()
                        || name == "Ptr"
                        || matches!(
                            kind_from_type_name(name),
                            Some(OwnedKind::Tensor | OwnedKind::Channel)
                        );
                });
                if !resource {
                    continue;
                }
            }
        } else if !f.name.ends_with("__drop") {
            continue;
        }
        drops.insert(format!("fn:{}", f.name));
    }
    drops
}

fn has_barrier(blk: &Block, barriers: &BTreeSet<String>) -> bool {
    let mut calls = BTreeSet::new();
    collect_block_calls(blk, &mut calls);
    !calls.is_disjoint(barriers)
}

fn module_observes_mem_counters(m: &Module, graph: &CallGraph) -> bool {
    // Test bodies are not call graph nodes. Use the same complete visitor
    // for them, including match guards, index expressions and format strings.
    let mut test_calls = BTreeSet::new();
    for item in &m.items {
        if let Item::Test(t) = item {
            collect_block_calls(&t.body, &mut test_calls);
        }
    }
    ["live_allocs", "freed_allocs", "freed_bytes"]
        .iter()
        .any(|name| graph.calls_method(name) || test_calls.contains(&format!("method:{name}")))
}

fn collect_calls_in_loops(blk: &Block, in_loop: bool, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                collect_expr_calls_in_loops(value, in_loop, out);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => collect_expr_calls_in_loops(v, in_loop, out),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_expr_calls_in_loops(cond, in_loop, out);
                collect_calls_in_loops(then_blk, in_loop, out);
                if let Some(eb) = else_blk {
                    collect_calls_in_loops(eb, in_loop, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_expr_calls_in_loops(cond, true, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                collect_expr_calls_in_loops(start, in_loop, out);
                collect_expr_calls_in_loops(end, in_loop, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::ForIn { iter, body, .. } => {
                collect_expr_calls_in_loops(iter, in_loop, out);
                collect_calls_in_loops(body, true, out);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_calls_in_loops(body, in_loop, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_expr_calls_in_loops(t, in_loop, out);
    }
}

fn collect_expr_calls_in_loops(e: &Expr, in_loop: bool, out: &mut BTreeSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            if in_loop {
                out.insert(callee.clone());
            }
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_expr_calls_in_loops(receiver, in_loop, out);
            for a in args {
                collect_expr_calls_in_loops(&a.expr, in_loop, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_calls_in_loops(lhs, in_loop, out);
            collect_expr_calls_in_loops(rhs, in_loop, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_expr_calls_in_loops(expr, in_loop, out),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_calls_in_loops(cond, in_loop, out);
            collect_calls_in_loops(then_blk, in_loop, out);
            collect_calls_in_loops(else_blk, in_loop, out);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_calls_in_loops(scrutinee, in_loop, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_calls_in_loops(g, in_loop, out);
                }
                collect_expr_calls_in_loops(&arm.body, in_loop, out);
            }
        }
        _ => {}
    }
}

#[derive(Default)]
struct EscapeScan {
    disqualified: bool,
    top_level_allocs: usize,
    repetitions: u64,
    has_map_or_strbuf: bool,
}

fn is_arena_ctor(receiver: &str, method: &str) -> (bool, bool) {
    match (receiver, method) {
        (
            "Vec",
            "new" | "new_f64" | "new_str" | "new_u8" | "new_f32" | "with_capacity"
            | "with_capacity_f64" | "with_capacity_str" | "with_capacity_u8" | "with_capacity_f32",
        ) => (true, false),
        (
            "Map" | "StrMap" | "StrBuf",
            "new" | "with_capacity" | "new_str" | "with_capacity_str",
        ) => (true, true),
        (r, m)
            if (r.starts_with("Vec<") || r.starts_with("Map<"))
                && matches!(m, "new" | "with_capacity") =>
        {
            (true, r.starts_with("Map<"))
        }
        _ => (false, false),
    }
}

impl EscapeScan {
    // Limit the number of times any one allocation can be retained, including
    // nested loops and calls. Sixteen permits short fixed batches without
    // turning a large constant loop into a function-long scratch buffer.
    fn allocate(&mut self, repetitions: u64) {
        self.repetitions = self.repetitions.max(repetitions);
        self.disqualified |= repetitions > 16;
    }
}

// Arguments are scanned separately. Only a scalar or an existing element can
// come back without retaining a fresh allocation for each trip through the loop.
fn in_place(receiver: Option<&str>, method: &str) -> bool {
    use crate::verify::builtins::{OPS, Op, lookup};
    use crate::verify::expr_ty::{owner_method_ty, vec_elem_ty};
    use std::sync::LazyLock;

    fn existing(op: &Op) -> bool {
        let result = op.result(op.owner);
        !op.params.contains(&"Fn")
            && (is_scalar_type(&result) || vec_elem_ty(op.owner).as_ref() == Some(&result))
    }

    if let Some(op) = receiver.and_then(|name| lookup(name, method, true)) {
        return op.effect.is_empty() && existing(op);
    }
    // User methods have been lowered to calls. For a value receiver the scan
    // has no type environment, so every overload must agree.
    static INSTANCE: LazyLock<BTreeMap<&str, bool>> = LazyLock::new(|| {
        let mut by_name = BTreeMap::new();
        for op in OPS.iter().filter(|op| !op.module) {
            *by_name.entry(op.name).or_insert(true) &= existing(op);
        }
        by_name
    });
    let name = method.strip_suffix("_unchecked").unwrap_or(method);
    INSTANCE
        .get(name)
        .copied()
        .unwrap_or_else(|| owner_method_ty(method).is_some())
}

fn scan_block_escape(blk: &Block, known: &BTreeMap<&str, u64>, trips: u64, scan: &mut EscapeScan) {
    if scan.disqualified {
        return;
    }
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => {
                scan_expr_escape(value, known, trips, scan);
            }
            Stmt::Assign { target, value, .. } => {
                if matches!(target, LValue::TableField { .. }) {
                    scan.disqualified = true;
                    return;
                }
                if let LValue::Index { index, .. } = target {
                    scan_expr_escape(index, known, trips, scan);
                }
                scan_expr_escape(value, known, trips, scan);
            }
            Stmt::ExprStmt { expr, .. } => scan_expr_escape(expr, known, trips, scan),
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    scan_expr_escape(v, known, trips, scan);
                }
            }
            Stmt::Fail { .. }
            | Stmt::Arena { .. }
            | Stmt::Spawn { .. }
            | Stmt::Parallel { .. }
            | Stmt::ParFor { .. } => {
                scan.disqualified = true;
                return;
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_expr_escape(cond, known, trips, scan);
                scan_block_escape(then_blk, known, trips, scan);
                if let Some(eb) = else_blk {
                    scan_block_escape(eb, known, trips, scan);
                }
            }
            Stmt::While { cond, body, .. } => {
                scan_expr_escape(cond, known, u64::MAX, scan);
                scan_block_escape(body, known, u64::MAX, scan);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                scan_expr_escape(start, known, trips, scan);
                scan_expr_escape(end, known, trips, scan);
                let count = match (start, end) {
                    (Expr::IntLit(lo, _), Expr::IntLit(hi, _)) => hi
                        .checked_sub(*lo)
                        .and_then(|n| u64::try_from(n).ok())
                        .unwrap_or(u64::MAX),
                    _ => u64::MAX,
                };
                scan_block_escape(body, known, trips.saturating_mul(count), scan);
            }
            Stmt::ForIn { iter, body, .. } => {
                scan_expr_escape(iter, known, trips, scan);
                scan_block_escape(body, known, u64::MAX, scan);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
        if scan.disqualified {
            return;
        }
    }
    if let Some(t) = &blk.tail {
        scan_expr_escape(t, known, trips, scan);
    }
}

/// Whether `callee` is `v.pop()` with its `Option`. It puts nothing into the vector.
fn is_pop(callee: &str) -> bool {
    callee.starts_with("__axiom_vec_pop")
}

fn scan_expr_escape(e: &Expr, known: &BTreeMap<&str, u64>, trips: u64, scan: &mut EscapeScan) {
    if scan.disqualified {
        return;
    }
    match e {
        Expr::Call { callee, args, .. } => {
            let Some(&cost) = known.get(callee.as_str()) else {
                scan.disqualified = true;
                return;
            };
            scan.allocate(trips.saturating_mul(cost));
            for a in args {
                if a.mode != ParamMode::Read && !is_pop(callee) {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, known, trips, scan);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                receiver.as_str(),
                "Mem" | "Arena" | "Channel" | "Task" | "Tensor" | "Net" | "Fs" | "Gpu" | "Http"
            ) {
                scan.disqualified = true;
                return;
            }
            let (is_ctor, is_map_or_sb) = is_arena_ctor(receiver, method);
            if !in_place(Some(receiver), method) {
                scan.allocate(trips);
            }
            if trips == 1 && (is_ctor || is_str_alloc_call(receiver, method)) {
                scan.top_level_allocs += 1;
                scan.has_map_or_strbuf |= is_map_or_sb;
            }
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, known, trips, scan);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            if !in_place(None, method) {
                scan.allocate(trips);
            }
            scan_expr_escape(receiver, known, trips, scan);
            for a in args {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                scan_expr_escape(&a.expr, known, trips, scan);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_expr_escape(lhs, known, trips, scan);
            scan_expr_escape(rhs, known, trips, scan);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => scan_expr_escape(expr, known, trips, scan),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                scan_expr_escape(v, known, trips, scan);
            }
        }
        Expr::FormatStr { parts, .. } => {
            scan.allocate(trips);
            scan.top_level_allocs += usize::from(trips == 1);
            for part in parts {
                if let FormatPart::Expr(expr) = part {
                    scan_expr_escape(expr, known, trips, scan);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            scan.allocate(trips);
            scan.top_level_allocs += usize::from(trips == 1);
            for el in elems {
                scan_expr_escape(el, known, trips, scan);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_expr_escape(cond, known, trips, scan);
            scan_block_escape(then_blk, known, trips, scan);
            scan_block_escape(else_blk, known, trips, scan);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_expr_escape(scrutinee, known, trips, scan);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_escape(g, known, trips, scan);
                }
                scan_expr_escape(&arm.body, known, trips, scan);
            }
        }
        Expr::TableIndex { .. } | Expr::TierRpc { .. } | Expr::Handle { .. } => {
            scan.disqualified = true;
        }
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..) => {}
        _ => scan.disqualified = true,
    }
}

/// Summarize the original bodies. A tentative callee arena can be removed
/// by escape checking, so never rely on it to reclaim the caller's storage.
fn function_arenas(
    m: &Module,
    graph: &CallGraph,
    called_in_loop: &BTreeSet<String>,
) -> BTreeSet<String> {
    let functions: BTreeMap<_, _> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some((f.name.as_str(), f)),
            _ => None,
        })
        .collect();
    let mut known = BTreeMap::new();
    let mut candidates = BTreeSet::new();
    for name in graph.functions_bottom_up() {
        let f = functions[name];
        let mut scan = EscapeScan::default();
        scan_block_escape(&f.body, &known, 1, &mut scan);
        if !scan.disqualified {
            known.insert(name, scan.repetitions);
            if should_auto_arena(f, called_in_loop, &scan) {
                candidates.insert(f.name.clone());
            }
        }
    }
    candidates
}

fn should_auto_arena(f: &FnDef, called_in_loop: &BTreeSet<String>, scan: &EscapeScan) -> bool {
    if f.name == "main"
        || f.name.starts_with("__")
        || f.tier == Tier::Gpu
        || !f.type_params.is_empty()
        || f.memo
        || !f.fails.is_empty()
    {
        return false;
    }
    if !matches!(
        f.ret_ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
    ) {
        return false;
    }
    if f.params.iter().any(|p| p.mode != ParamMode::Read) {
        return false;
    }
    if scan.top_level_allocs == 0 {
        return false;
    }
    // Promote when called repeatedly in a loop (massive malloc/free elimination via cached slab)
    // OR when allocating multiple scratch containers including Map/StrBuf.
    called_in_loop.contains(&f.name) || (scan.top_level_allocs >= 2 && scan.has_map_or_strbuf)
}

fn zero_expr_for_scalar(ty: &TypeExpr, span: Span) -> Expr {
    match ty {
        TypeExpr::F64 => Expr::FloatLit(0.0f64.to_bits(), span),
        TypeExpr::Bool => Expr::BoolLit(false, span),
        TypeExpr::I64 => Expr::i64_const(0, span),
        _ => Expr::IntLit(0, span),
    }
}

fn wrap_fn_in_auto_arena(f: &mut FnDef) {
    let span = f.body.span;
    let orig_stmts = std::mem::take(&mut f.body.stmts);
    let orig_tail = f.body.tail.take();

    if f.ret_ty == TypeExpr::Unit {
        let mut inner_stmts = orig_stmts;
        if let Some(t) = orig_tail {
            inner_stmts.push(Stmt::ExprStmt { expr: *t, span });
        }
        f.body.stmts.push(Stmt::Arena {
            body: Block {
                stmts: inner_stmts,
                tail: None,
                span,
            },
            span,
        });
        return;
    }

    let ret_var = "__auto_arena_ret".to_string();
    let mut inner_stmts = orig_stmts;
    if let Some(t) = orig_tail {
        inner_stmts.push(Stmt::Assign {
            target: LValue::Var(ret_var.clone(), span),
            op: AssignOp::Assign,
            value: *t,
            span,
        });
    }
    f.body.stmts.push(Stmt::Let {
        mutable: true,
        name: ret_var.clone(),
        ty: Some(f.ret_ty.clone()),
        value: zero_expr_for_scalar(&f.ret_ty, span),
        span,
    });
    f.body.stmts.push(Stmt::Arena {
        body: Block {
            stmts: inner_stmts,
            tail: None,
            span,
        },
        span,
    });
    f.body.tail = Some(Box::new(Expr::Var(ret_var, span)));
}

// ============================================================================
// PER-ITERATION LOOP AUTO-ARENA (O(1) Flat Memory for Temp Strings & Scratch)
// ============================================================================

fn is_scalar_type(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
    )
}

fn infer_quick_var_ty(ty_ann: Option<&TypeExpr>, val: &Expr) -> Option<TypeExpr> {
    if let Some(t) = ty_ann {
        return Some(t.clone());
    }
    match val {
        Expr::IntLit(_, _) => Some(TypeExpr::U64),
        Expr::FloatLit(_, _) => Some(TypeExpr::F64),
        Expr::BoolLit(_, _) => Some(TypeExpr::Bool),
        Expr::StrLit(_, _) | Expr::FormatStr { .. } => Some(TypeExpr::Str),
        Expr::Unary {
            op: UnaryOp::Neg, ..
        } => Some(TypeExpr::I64),
        Expr::Unary {
            op: UnaryOp::Not, ..
        } => Some(TypeExpr::Bool),
        Expr::MethodCall {
            receiver, method, ..
        } => match (receiver.as_str(), method.as_str()) {
            ("Str", "len" | "to_u64" | "byte_at" | "count_byte" | "parse_u64_at") => {
                Some(TypeExpr::U64)
            }
            (TEXT, "byte_at" | "byte_at_or") => Some(TypeExpr::U64),
            (TEXT, "slice_eq" | "slices_eq") => Some(TypeExpr::Bool),
            ("Str", "find_byte") => Some(TypeExpr::I64),
            ("Str", "eq" | "contains" | "starts_with" | "ends_with") => Some(TypeExpr::Bool),
            ("Str", "concat" | "slice" | "trim" | "replace") => Some(TypeExpr::Str),
            ("Clock", "now_ns" | "now_ms" | "elapsed_us") => Some(TypeExpr::U64),
            _ => None,
        },
        _ => None,
    }
}

fn is_str_alloc_call(receiver: &str, method: &str) -> bool {
    receiver == "Str" && matches!(method, "concat" | "slice" | "trim" | "replace")
}

fn is_read_only_query(method: &str) -> bool {
    matches!(
        method,
        "len" | "get" | "get_unchecked" | "has" | "sum" | "wrapping_sum" | "is_empty" | "as_str"
    )
}

#[derive(Default)]
struct LoopIterScan {
    disqualified: bool,
    has_heap_alloc: bool,
}

fn is_strbuf_borrowing_method(receiver: &str, method: &str, arg_idx: usize) -> bool {
    match (receiver, method) {
        (
            "Str",
            "len" | "eq" | "contains" | "starts_with" | "ends_with" | "byte_at" | "find_byte"
            | "count_byte" | "parse_u64_at" | "to_u64" | "eq_slice" | "slice_eq" | "slice"
            | "concat" | "trim" | "replace" | "split" | "to_lower" | "to_upper",
        )
        | (TEXT, _)
        | ("Out", "str" | "slice" | "write_file" | "write_exec_file")
        | ("Console", "print")
        | ("Io", "read_file" | "read_sibling" | "env")
        | ("Fs", "read_text" | "write_text")
        | ("Json", "get_u64" | "get_str" | "parse") => true,
        (_, "get" | "get_or" | "has" | "remove" | "set") if arg_idx == 0 => true,
        _ => false,
    }
}

fn scan_loop_iter_block(
    blk: &Block,
    outer_tys: &BTreeMap<String, Option<TypeExpr>>,
    locals: &mut BTreeSet<String>,
    scan: &mut LoopIterScan,
) {
    if scan.disqualified {
        return;
    }
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                scan_loop_iter_expr(value, outer_tys, locals, false, false, scan);
                locals.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        if !locals.contains(v) {
                            // Outer variable mutation is only escape-safe when its type is scalar!
                            if !outer_tys
                                .get(v)
                                .and_then(|t| t.as_ref())
                                .is_some_and(is_scalar_type)
                            {
                                scan.disqualified = true;
                                return;
                            }
                        }
                    }
                    LValue::Field { base, .. } | LValue::Index { base, .. } => {
                        if !locals.contains(base) {
                            scan.disqualified = true;
                            return;
                        }
                        if let LValue::Index { index, .. } = target {
                            scan_loop_iter_expr(index, outer_tys, locals, false, false, scan);
                        }
                    }
                    LValue::TableField { .. } => {
                        scan.disqualified = true;
                        return;
                    }
                }
                scan_loop_iter_expr(value, outer_tys, locals, false, false, scan);
            }
            Stmt::ExprStmt { expr, .. } => {
                scan_loop_iter_expr(expr, outer_tys, locals, false, false, scan);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_loop_iter_expr(cond, outer_tys, locals, false, false, scan);
                let mut tl = locals.clone();
                scan_loop_iter_block(then_blk, outer_tys, &mut tl, scan);
                if let Some(eb) = else_blk {
                    let mut el = locals.clone();
                    scan_loop_iter_block(eb, outer_tys, &mut el, scan);
                }
            }
            // Control flow that exits early or creates nested/concurrent scopes disqualifies
            // loop-body auto-arena wrapping so `arena_enter`/`arena_exit` always balance 1:1.
            Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Arena { .. }
            | Stmt::Spawn { .. }
            | Stmt::Parallel { .. }
            | Stmt::ParFor { .. }
            | Stmt::While { .. }
            | Stmt::ForRange { .. }
            | Stmt::ForIn { .. } => {
                scan.disqualified = true;
                return;
            }
        }
        if scan.disqualified {
            return;
        }
    }
    if let Some(t) = &blk.tail {
        scan_loop_iter_expr(t, outer_tys, locals, false, false, scan);
    }
}

fn scan_loop_iter_expr(
    e: &Expr,
    outer_tys: &BTreeMap<String, Option<TypeExpr>>,
    locals: &BTreeSet<String>,
    in_strbuf_push: bool,
    in_borrowing_arg: bool,
    scan: &mut LoopIterScan,
) {
    if scan.disqualified {
        return;
    }
    match e {
        Expr::FormatStr { parts, .. } => {
            if !in_strbuf_push {
                scan.has_heap_alloc = true;
            }
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    scan_loop_iter_expr(ex, outer_tys, locals, false, false, scan);
                }
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                receiver.as_str(),
                "Mem" | "Arena" | "Channel" | "Task" | "Tensor" | "Net" | "Fs" | "Gpu" | "Http"
            ) {
                scan.disqualified = true;
                return;
            }
            let (is_ctor, _) = is_arena_ctor(receiver, method);
            let is_copying_as_str = method == "as_str" && args.is_empty() && !in_borrowing_arg;
            if is_ctor || is_str_alloc_call(receiver, method) || is_copying_as_str {
                scan.has_heap_alloc = true;
            }
            // If calling a method on an outer variable, only allow read-only queries so no
            // arena-allocated pointer can be stored inside an outer container!
            if outer_tys.contains_key(receiver)
                && !locals.contains(receiver)
                && !is_read_only_query(method)
            {
                scan.disqualified = true;
                return;
            }
            let sb_push = method == "push_str" && args.len() == 1;
            for (idx, a) in args.iter().enumerate() {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                let borrows = is_strbuf_borrowing_method(receiver, method, idx)
                    || (sb_push
                        && !matches!(
                            &a.expr,
                            Expr::MethodCall { receiver: r, method: m, .. }
                                if m == "as_str" && r == receiver
                        ));
                scan_loop_iter_expr(&a.expr, outer_tys, locals, sb_push, borrows, scan);
            }
        }
        Expr::Call { callee, args, .. } => {
            for a in args {
                let is_local = || root_var(&a.expr).is_some_and(|v| locals.contains(v));
                if a.mode != ParamMode::Read && !(is_pop(callee) && is_local()) {
                    scan.disqualified = true;
                    return;
                }
                scan_loop_iter_expr(&a.expr, outer_tys, locals, false, false, scan);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            // The same for a part of an outer variable, like `p.names.push(..)`.
            let is_local = root_var(receiver).is_some_and(|v| locals.contains(v));
            if !is_local && !is_read_only_query(method) {
                scan.disqualified = true;
                return;
            }
            if method == "as_str" && args.is_empty() && !in_borrowing_arg {
                scan.has_heap_alloc = true;
            }
            scan_loop_iter_expr(receiver, outer_tys, locals, false, false, scan);
            for (idx, a) in args.iter().enumerate() {
                if a.mode != ParamMode::Read {
                    scan.disqualified = true;
                    return;
                }
                let borrows = is_strbuf_borrowing_method("", method, idx);
                scan_loop_iter_expr(&a.expr, outer_tys, locals, false, borrows, scan);
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let borrows = matches!(op, crate::ast::BinOp::Eq | crate::ast::BinOp::Ne);
            scan_loop_iter_expr(lhs, outer_tys, locals, false, borrows, scan);
            scan_loop_iter_expr(rhs, outer_tys, locals, false, borrows, scan);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            scan_loop_iter_expr(expr, outer_tys, locals, false, false, scan)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                scan_loop_iter_expr(v, outer_tys, locals, false, false, scan);
            }
        }
        Expr::VecLit { elems, .. } => {
            scan.has_heap_alloc = true;
            for el in elems {
                scan_loop_iter_expr(el, outer_tys, locals, false, false, scan);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_loop_iter_expr(cond, outer_tys, locals, false, false, scan);
            let mut tl = locals.clone();
            scan_loop_iter_block(then_blk, outer_tys, &mut tl, scan);
            let mut el = locals.clone();
            scan_loop_iter_block(else_blk, outer_tys, &mut el, scan);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_loop_iter_expr(scrutinee, outer_tys, locals, false, false, scan);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_loop_iter_expr(g, outer_tys, locals, false, false, scan);
                }
                scan_loop_iter_expr(&arm.body, outer_tys, locals, false, false, scan);
            }
        }
        Expr::TableIndex { .. } | Expr::TierRpc { .. } | Expr::Handle { .. } => {
            scan.disqualified = true;
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
enum LoopPass<'a> {
    Promote(&'a BTreeSet<String>),
    Reuse,
}

fn process_loop_block(
    blk: &mut Block,
    outer_tys: &mut BTreeMap<String, Option<TypeExpr>>,
    pass: LoopPass<'_>,
    in_arena: bool,
) -> usize {
    // Straight-line code needs no local type map. Declarations after the
    // last potential loop are also out of scope for every candidate.
    let Some(last) = blk.stmts.iter().rposition(|s| {
        matches!(
            s,
            Stmt::While { .. } | Stmt::ForRange { .. } | Stmt::If { .. } | Stmt::Arena { .. }
        )
    }) else {
        return 0;
    };
    let mut promoted = 0usize;
    for stmt in &mut blk.stmts[..=last] {
        let (body, span, index) = match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let inferred = infer_quick_var_ty(ty.as_ref(), value);
                outer_tys.insert(name.clone(), inferred);
                continue;
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                for branch in std::iter::once(then_blk).chain(else_blk) {
                    promoted += process_loop_block(branch, &mut outer_tys.clone(), pass, in_arena);
                }
                continue;
            }
            Stmt::Arena { body, .. } => {
                promoted += process_loop_block(body, &mut outer_tys.clone(), pass, true);
                continue;
            }
            Stmt::ForRange {
                var, body, span, ..
            } => (body, *span, Some(var.as_str())),
            Stmt::While { body, span, .. } => (body, *span, None),
            _ => continue,
        };

        // Declarations inside the loop do not belong to its outer scope.
        let mut inner = outer_tys.clone();
        if let Some(var) = index {
            inner.insert(var.into(), Some(TypeExpr::U64));
        }
        promoted += process_loop_block(body, &mut inner, pass, in_arena);
        let LoopPass::Promote(barriers) = pass else {
            scratch::reuse_vector(stmt, outer_tys, true);
            continue;
        };
        if body.tail.is_some() {
            continue;
        }
        let promote = if in_arena {
            scratch::is_scratch_iteration(body, outer_tys, index)
        } else {
            let mut scan = LoopIterScan::default();
            let mut locals = index.into_iter().map(String::from).collect();
            scan_loop_iter_block(body, outer_tys, &mut locals, &mut scan);
            !scan.disqualified && scan.has_heap_alloc && !has_barrier(body, barriers)
        };
        if promote {
            let stmts = std::mem::take(&mut body.stmts);
            body.stmts.push(Stmt::Arena {
                body: Block {
                    stmts,
                    tail: None,
                    span,
                },
                span,
            });
            promoted += 1;
        } else if !in_arena {
            // Nested numeric fills can pass the scratch proof even when
            // the general arena scan rejects the inner loop.
            scratch::reuse_vector(stmt, outer_tys, false);
        }
    }
    promoted
}

/// Takes away what `process_loop_block` added to the loops at the places that `is_unsafe`.
/// Returns how many these were.
fn remove_loop_arenas(blk: &mut Block, is_unsafe: &impl Fn(Span) -> bool) -> usize {
    let mut removed = 0usize;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                removed += remove_loop_arenas(then_blk, is_unsafe);
                if let Some(eb) = else_blk {
                    removed += remove_loop_arenas(eb, is_unsafe);
                }
            }
            Stmt::ForRange { body, span, .. } | Stmt::While { body, span, .. } => {
                removed += remove_loop_arenas(body, is_unsafe);
                // One in the source has a place of its own.
                match &mut body.stmts[..] {
                    [
                        Stmt::Arena {
                            body: inner,
                            span: at,
                        },
                    ] if at == span && is_unsafe(*span) => {
                        body.stmts = std::mem::take(&mut inner.stmts);
                        removed += 1;
                    }
                    _ => {}
                }
            }
            Stmt::Arena { body, .. } => removed += remove_loop_arenas(body, is_unsafe),
            _ => {}
        }
    }
    removed
}
