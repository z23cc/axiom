//! Shared Linear-Scan Liveness Register Allocator (Poletto & Sarkar) for Zero-LLVM Native Backends.
//!
//! Powers BOTH:
//!   - Direct ARM64 (`--fast` & `--jit`): recycles the 8 callee-saved hardware registers `X19..X26`
//!   - Direct x86_64 (`--fast-x64` & `--jit`): recycles the 5 callee-saved hardware registers `RBX, R12..R15`
//!
//! Eliminates stack spills in functions with many sequential or branch-local temporaries while
//! strictly preserving liveness across loop back-edges, branches, assignments, and auto-drops.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Default)]
pub struct RegAllocPlan {
    /// Assigned hardware/spill slot for each participating scalar `let` variable.
    pub var_slots: HashMap<String, usize>,
    /// First slot index after the linear-scan pool (`base_slot + num_plan_slots`).
    /// Non-participating allocations (structs, payload enums, loop vars, shadowed lets)
    /// allocate from `end_slot` upward so they are 100% disjoint from recycled slots.
    pub end_slot: usize,
    /// Number of unique slots used by all planned variables.
    pub num_plan_slots: usize,
    /// Number of participating variables that reused an already-allocated slot.
    pub reused_regs: usize,
    /// Number of stack spills eliminated compared to naive sequential slot assignment.
    pub spills_avoided: usize,
}

#[derive(Debug, Clone)]
struct LiveInterval {
    name: String,
    start: usize,
    end: usize,
}

/// Compute a sound Linear-Scan register allocation plan for scalar `let` variables in `f`.
///
/// - `base_slot`: number of slots reserved at `0..base_slot` for flattened function parameters.
/// - `num_hw_regs`: number of callee-saved hardware registers (`8` on ARM64, `5` on x86_64).
/// - `naive_total_slots`: total slots without linear-scan recycling (used to compute `spills_avoided`).
pub fn compute_linear_scan_plan(
    f: &FnDef,
    base_slot: usize,
    num_hw_regs: usize,
    naive_total_slots: usize,
    struct_names: &BTreeSet<String>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
) -> RegAllocPlan {
    // Step 1: Collect declaration counts, parameter names, and aggregate-typed variables.
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    let mut param_names: BTreeSet<String> = BTreeSet::new();
    let mut non_eligible: BTreeSet<String> = BTreeSet::new();

    for p in &f.params {
        *decl_counts.entry(p.name.clone()).or_insert(0) += 1;
        param_names.insert(p.name.clone());
        non_eligible.insert(p.name.clone());
        if is_aggregate_type(&p.ty, struct_names, payload_enums) {
            non_eligible.insert(p.name.clone());
        }
    }

    let mut agg_vars: BTreeSet<String> = BTreeSet::new();
    for p in &f.params {
        if is_aggregate_type(&p.ty, struct_names, payload_enums) {
            agg_vars.insert(p.name.clone());
        }
    }

    scan_decls_block(
        &f.body,
        &mut decl_counts,
        &mut agg_vars,
        &mut non_eligible,
        struct_names,
        payload_enums,
        fn_ret_type,
        false,
    );

    // Any variable declared more than once (shadowed) or aggregate-typed is excluded conservatively.
    for (name, &cnt) in &decl_counts {
        if cnt > 1 {
            non_eligible.insert(name.clone());
        }
    }
    for av in &agg_vars {
        non_eligible.insert(av.clone());
    }

    // Step 2: Compute exact live intervals [start, end] across sequential statements, branches, and loops.
    let mut liveness = LivenessBuilder {
        pt: 0,
        non_eligible: &non_eligible,
        param_names: &param_names,
        intervals: HashMap::new(),
    };
    liveness.visit_block(&f.body);

    if liveness.intervals.is_empty() {
        return RegAllocPlan {
            var_slots: HashMap::new(),
            end_slot: base_slot,
            num_plan_slots: 0,
            reused_regs: 0,
            spills_avoided: 0,
        };
    }

    // Step 3: Poletto & Sarkar Linear-Scan Allocation sorted by increasing start point.
    let mut sorted: Vec<LiveInterval> = liveness
        .intervals
        .into_iter()
        .map(|(name, (start, end))| LiveInterval { name, start, end })
        .collect();
    sorted.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.name.cmp(&b.name)));

    // active: Vec<(end_point, assigned_slot)> kept sorted by increasing end_point
    let mut active: Vec<(usize, usize)> = Vec::new();
    let mut free_slots: BTreeSet<usize> = BTreeSet::new();
    let mut next_pool_slot = base_slot;
    let mut var_slots: HashMap<String, usize> = HashMap::new();
    let mut reused_regs = 0usize;

    for iv in &sorted {
        // Expire intervals strictly ended BEFORE `iv.start` (`end < iv.start`),
        // guaranteeing zero overlap even if `iv`'s initializer reads a variable whose last use is `iv.start`.
        let mut still_active = Vec::with_capacity(active.len());
        for (end_pt, slot) in active.drain(..) {
            if end_pt < iv.start {
                free_slots.insert(slot);
            } else {
                still_active.push((end_pt, slot));
            }
        }
        active = still_active;

        let chosen_slot = if let Some(&lowest) = free_slots.iter().next() {
            free_slots.remove(&lowest);
            reused_regs += 1;
            lowest
        } else {
            let s = next_pool_slot;
            next_pool_slot += 1;
            s
        };

        var_slots.insert(iv.name.clone(), chosen_slot);
        active.push((iv.end, chosen_slot));
    }

    let num_plan_slots = next_pool_slot - base_slot;
    let opt_total_slots = naive_total_slots
        .saturating_sub(reused_regs)
        .max(next_pool_slot);
    let naive_spills = naive_total_slots.saturating_sub(num_hw_regs);
    let opt_spills = opt_total_slots.saturating_sub(num_hw_regs);
    let spills_avoided = naive_spills.saturating_sub(opt_spills);

    RegAllocPlan {
        var_slots,
        end_slot: next_pool_slot,
        num_plan_slots,
        reused_regs,
        spills_avoided,
    }
}

fn is_aggregate_type(
    ty: &TypeExpr,
    struct_names: &BTreeSet<String>,
    payload_enums: &BTreeSet<String>,
) -> bool {
    match ty {
        TypeExpr::Named(n) => struct_names.contains(n) || payload_enums.contains(n),
        TypeExpr::Typestate(ts, _) => payload_enums.contains(ts),
        _ => false,
    }
}

fn is_aggregate_expr(
    e: &Expr,
    agg_vars: &BTreeSet<String>,
    struct_names: &BTreeSet<String>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
) -> bool {
    match e {
        Expr::StructLit { name, .. } => struct_names.contains(name),
        Expr::VariantLit { typestate, .. } => payload_enums.contains(typestate),
        Expr::Var(n, _) => agg_vars.contains(n),
        Expr::Call { callee, .. } => fn_ret_type
            .get(callee)
            .is_some_and(|t| is_aggregate_type(t, struct_names, payload_enums)),
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            then_blk.tail.as_deref().is_some_and(|t| {
                is_aggregate_expr(t, agg_vars, struct_names, payload_enums, fn_ret_type)
            }) || else_blk.tail.as_deref().is_some_and(|t| {
                is_aggregate_expr(t, agg_vars, struct_names, payload_enums, fn_ret_type)
            })
        }
        Expr::Match { arms, .. } => arms.iter().any(|a| {
            is_aggregate_expr(&a.body, agg_vars, struct_names, payload_enums, fn_ret_type)
        }),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_decls_block(
    blk: &Block,
    decl_counts: &mut HashMap<String, usize>,
    agg_vars: &mut BTreeSet<String>,
    non_eligible: &mut BTreeSet<String>,
    struct_names: &BTreeSet<String>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
    in_parallel: bool,
) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                *decl_counts.entry(name.clone()).or_insert(0) += 1;
                if in_parallel
                    || ty
                        .as_ref()
                        .is_some_and(|t| is_aggregate_type(t, struct_names, payload_enums))
                    || is_aggregate_expr(value, agg_vars, struct_names, payload_enums, fn_ret_type)
                {
                    if !in_parallel {
                        agg_vars.insert(name.clone());
                    }
                    non_eligible.insert(name.clone());
                }
                scan_decls_expr(
                    value,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::Assign { value, .. } => {
                scan_decls_expr(
                    value,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                scan_decls_expr(
                    v,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::ExprStmt { expr, .. } => {
                scan_decls_expr(
                    expr,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_decls_expr(
                    cond,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
                scan_decls_block(
                    then_blk,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
                if let Some(eb) = else_blk {
                    scan_decls_block(
                        eb,
                        decl_counts,
                        agg_vars,
                        non_eligible,
                        struct_names,
                        payload_enums,
                        fn_ret_type,
                        in_parallel,
                    );
                }
            }
            Stmt::While { cond, body, .. } => {
                scan_decls_expr(
                    cond,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                *decl_counts.entry(var.clone()).or_insert(0) += 1;
                non_eligible.insert(var.clone());
                scan_decls_expr(
                    start,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
                scan_decls_expr(
                    end,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::ParFor { var, body, .. } => {
                *decl_counts.entry(var.clone()).or_insert(0) += 1;
                non_eligible.insert(var.clone());
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    true,
                );
            }
            Stmt::ForIn { var, body, .. } => {
                *decl_counts.entry(var.clone()).or_insert(0) += 1;
                non_eligible.insert(var.clone());
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    true,
                );
            }
            Stmt::Arena { body, .. } => {
                scan_decls_block(
                    body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        scan_decls_expr(
            t,
            decl_counts,
            agg_vars,
            non_eligible,
            struct_names,
            payload_enums,
            fn_ret_type,
            in_parallel,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_decls_expr(
    e: &Expr,
    decl_counts: &mut HashMap<String, usize>,
    agg_vars: &mut BTreeSet<String>,
    non_eligible: &mut BTreeSet<String>,
    struct_names: &BTreeSet<String>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
    in_parallel: bool,
) {
    match e {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_decls_expr(
                cond,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
            scan_decls_block(
                then_blk,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
            scan_decls_block(
                else_blk,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_decls_expr(
                scrutinee,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
            for arm in arms {
                match &arm.pattern {
                    Pattern::Bind(b) => {
                        *decl_counts.entry(b.clone()).or_insert(0) += 1;
                        non_eligible.insert(b.clone());
                    }
                    Pattern::Variant { bind: Some(b), .. } => {
                        *decl_counts.entry(b.clone()).or_insert(0) += 1;
                        non_eligible.insert(b.clone());
                    }
                    _ => {}
                }
                if let Some(g) = &arm.guard {
                    scan_decls_expr(
                        g,
                        decl_counts,
                        agg_vars,
                        non_eligible,
                        struct_names,
                        payload_enums,
                        fn_ret_type,
                        in_parallel,
                    );
                }
                scan_decls_expr(
                    &arm.body,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_decls_expr(
                lhs,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
            scan_decls_expr(
                rhs,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. } => {
            scan_decls_expr(
                expr,
                decl_counts,
                agg_vars,
                non_eligible,
                struct_names,
                payload_enums,
                fn_ret_type,
                in_parallel,
            );
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                scan_decls_expr(
                    &a.expr,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                scan_decls_expr(
                    v,
                    decl_counts,
                    agg_vars,
                    non_eligible,
                    struct_names,
                    payload_enums,
                    fn_ret_type,
                    in_parallel,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    scan_decls_expr(
                        ex,
                        decl_counts,
                        agg_vars,
                        non_eligible,
                        struct_names,
                        payload_enums,
                        fn_ret_type,
                        in_parallel,
                    );
                }
            }
        }
        _ => {}
    }
}

struct LivenessBuilder<'a> {
    pt: usize,
    non_eligible: &'a BTreeSet<String>,
    param_names: &'a BTreeSet<String>,
    intervals: HashMap<String, (usize, usize)>,
}

impl<'a> LivenessBuilder<'a> {
    fn mark_use(&mut self, name: &str) {
        if let Some((_, end)) = self.intervals.get_mut(name) {
            if self.pt > *end {
                *end = self.pt;
            }
        }
    }

    fn define_var(&mut self, name: &str) {
        if !self.non_eligible.contains(name) && !self.param_names.contains(name) {
            self.intervals.insert(name.to_string(), (self.pt, self.pt));
        }
    }

    fn extend_outer_live_across_loop(&mut self, loop_start: usize, loop_end: usize) {
        for (start, end) in self.intervals.values_mut() {
            if *start < loop_start && *end >= loop_start && loop_end > *end {
                *end = loop_end;
            }
        }
    }

    fn visit_block(&mut self, blk: &Block) {
        for stmt in &blk.stmts {
            self.visit_stmt(stmt);
        }
        if let Some(t) = &blk.tail {
            self.visit_expr(t);
            self.pt += 1;
        }
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { name, value, .. } => {
                self.visit_expr(value);
                self.define_var(name);
                self.pt += 1;
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => self.mark_use(v),
                    LValue::Field { base, .. } => self.mark_use(base),
                    LValue::TableField { table, key, .. } => {
                        self.mark_use(table);
                        self.visit_expr(key);
                    }
                    LValue::Index { base, index, .. } => {
                        self.mark_use(base);
                        self.visit_expr(index);
                    }
                }
                self.visit_expr(value);
                self.pt += 1;
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.visit_expr(v);
                }
                self.pt += 1;
            }
            Stmt::Fail { message, .. } => {
                if let Some(m) = message {
                    self.visit_expr(m);
                }
                self.pt += 1;
            }
            Stmt::ExprStmt { expr, .. } => {
                self.visit_expr(expr);
                self.pt += 1;
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.visit_expr(cond);
                self.pt += 1;
                self.visit_block(then_blk);
                if let Some(eb) = else_blk {
                    self.visit_block(eb);
                }
            }
            Stmt::While { cond, body, .. } => {
                let loop_start = self.pt;
                self.visit_expr(cond);
                self.pt += 1;
                self.visit_block(body);
                let loop_end = self.pt;
                self.extend_outer_live_across_loop(loop_start, loop_end);
                self.pt += 1;
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                self.visit_expr(start);
                self.visit_expr(end);
                self.pt += 1;
                let loop_start = self.pt;
                self.visit_block(body);
                let loop_end = self.pt;
                self.extend_outer_live_across_loop(loop_start, loop_end);
                self.pt += 1;
            }
            Stmt::ForIn { iter, body, .. } => {
                self.visit_expr(iter);
                self.pt += 1;
                let loop_start = self.pt;
                self.visit_block(body);
                let loop_end = self.pt;
                self.extend_outer_live_across_loop(loop_start, loop_end);
                self.pt += 1;
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.visit_block(body);
            }
        }
    }

    fn visit_expr(&mut self, e: &Expr) {
        match e {
            Expr::Var(n, _) => self.mark_use(n),
            Expr::Binary { lhs, rhs, .. } => {
                self.visit_expr(lhs);
                self.visit_expr(rhs);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.visit_expr(expr),
            Expr::TableIndex { table, key, .. } => {
                self.mark_use(table);
                self.visit_expr(key);
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.visit_expr(v);
                }
            }
            Expr::Call { args, .. } => {
                for a in args {
                    self.visit_expr(&a.expr);
                }
            }
            Expr::MethodCall { receiver, args, .. } => {
                self.mark_use(receiver);
                for a in args {
                    self.visit_expr(&a.expr);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.visit_expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.visit_expr(g);
                    }
                    self.visit_expr(&arm.body);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.visit_expr(cond);
                self.visit_block(then_blk);
                self.visit_block(else_blk);
            }
            Expr::TierRpc { body, .. } => self.visit_block(body),
            Expr::Handle { body, arms, .. } => {
                self.visit_expr(body);
                for arm in arms {
                    self.visit_expr(&arm.body);
                }
            }
            Expr::Closure { body, .. } => self.visit_expr(body),
            Expr::FormatStr { parts, .. } => {
                for p in parts {
                    if let FormatPart::Expr(ex) = p {
                        self.visit_expr(ex);
                    }
                }
            }
            Expr::VecLit { elems, .. } => {
                for el in elems {
                    self.visit_expr(el);
                }
            }
            _ => {}
        }
    }
}
