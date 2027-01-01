//! Turns every `spawn { ... }` into a function of its own, and finds the branches of a `parallel`.
//!
//! It runs after `drop_pass`, which has put the `Channel.__retain()` of the parent and the drops of
//! the task into the code. The body becomes `fn __ax_spawn_worker_K(__ctx) -> u64`, and the
//! statement starts it with `Task.spawn_inline` or `Task.spawn`. No backend lowers a `spawn` itself.

use super::egraph::{MutatedVars, collect_stmt_mutated_vars};
use super::shorthand::{Part, each_part, each_stmt_part};
use crate::ast::*;
use crate::verify::expr_ty::{DeclaredTypes, VarTy};
use std::collections::{BTreeMap, BTreeSet};

/// The type of a heap block of words that goes to another thread or through a channel, and the
/// receiver of its methods. No program can have a type with this name.
pub(crate) const CTX: &str = "%Ctx";

/// The words that a task gets without a heap block.
const INLINE_WORDS: usize = 4;

fn ctx_getter(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::F64 => "get_f64",
        TypeExpr::I64 => "get_i64",
        TypeExpr::Bool => "get_bool",
        TypeExpr::Str
        | TypeExpr::Fn { .. }
        | TypeExpr::Named(_)
        | TypeExpr::Typestate(..)
        | TypeExpr::Union(_) => "get_ptr",
        TypeExpr::U64 | TypeExpr::Key(_) | TypeExpr::Unit => "get_u64",
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ctx_getter(inner),
    }
}

fn static_call(receiver: &str, method: &str, args: Vec<Expr>, span: Span) -> Expr {
    Expr::MethodCall {
        receiver: receiver.into(),
        method: method.into(),
        args: args.into_iter().map(CallArg::read).collect(),
        span,
    }
}

fn expr_stmt(expr: Expr) -> Stmt {
    let span = expr.span();
    Stmt::ExprStmt { expr, span }
}

/// Outlines every `spawn` of the module and returns their number. A `spawn` stays if it uses a
/// variable of unknown type, and then the lowering to SSA refuses the function.
pub fn outline_spawns(m: &mut Module) -> usize {
    let mut outliner = Outliner {
        types: &DeclaredTypes::of(m),
        structs: BTreeMap::new(),
        workers: Vec::new(),
    };
    for item in &m.items {
        if let Item::Struct(sd) = item
            && sd.type_params.is_empty()
        {
            let fields = sd.fields.iter().map(|f| (f.name.clone(), f.ty.clone()));
            outliner.structs.insert(sd.name.clone(), fields.collect());
        }
    }
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let params = f.params.iter();
                let mut vars = params
                    .map(|p| (p.name.clone(), Some(p.ty.clone())))
                    .collect();
                outliner.block(&mut f.body, &mut vars);
            }
            _ => {}
        }
    }
    let workers = outliner.workers;
    let count = workers.len();
    if count > 0 {
        let names: BTreeSet<_> = workers.iter().map(|w| w.name.clone()).collect();
        m.items.extend(workers.into_iter().map(Item::Fn));
        crate::opt::mono::helper_uses::infer(m, |f| names.contains(&f.name));
    }
    count
}

/// The variables of a function at one place. The type of a variable can be unknown.
type Vars = BTreeMap<String, Option<TypeExpr>>;

struct Outliner<'a> {
    types: &'a DeclaredTypes,
    structs: BTreeMap<String, Vec<(String, TypeExpr)>>,
    workers: Vec<FnDef>,
}

impl Outliner<'_> {
    fn scoped(&mut self, blk: &mut Block, vars: &Vars) {
        self.block(blk, &mut vars.clone());
    }

    fn block(&mut self, blk: &mut Block, vars: &mut Vars) {
        for stmt in std::mem::take(&mut blk.stmts) {
            self.stmt(stmt, vars, &mut blk.stmts);
        }
        if let Some(tail) = &mut blk.tail {
            self.expr(tail, vars);
        }
    }

    /// The type of the value of a `let`.
    fn value_ty(&self, value: &Expr, vars: &Vars) -> Option<TypeExpr> {
        if let Some(ty) = self.types.expr_ty(value, &|name| lookup(vars, name)) {
            return Some(ty);
        }
        match value {
            // `for x in v` copies a vector with `slice`, also one that has no `slice` for programs.
            Expr::MethodCall {
                receiver, method, ..
            } if method == "slice" => vars.get(receiver).cloned().flatten(),
            // It always leaves the function, so nothing uses the variable.
            _ => expr_always_terminates(value).then_some(TypeExpr::Unit),
        }
    }

    fn stmt(&mut self, mut stmt: Stmt, vars: &mut Vars, out: &mut Vec<Stmt>) {
        match &mut stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let ty = ty.clone().or_else(|| self.value_ty(value, vars));
                self.expr(value, vars);
                vars.insert(name.clone(), ty);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    self.expr(key, vars);
                }
                self.expr(value, vars);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                value.iter_mut().for_each(|v| self.expr(v, vars));
            }
            Stmt::ExprStmt { expr, .. } => self.expr(expr, vars),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, vars);
                self.scoped(then_blk, vars);
                else_blk.iter_mut().for_each(|b| self.scoped(b, vars));
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond, vars);
                self.scoped(body, vars);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                let outer = &|name: &str| lookup(vars, name);
                let known =
                    [&*start, &*end].map(|bound| self.types.expr_ty(bound, outer).is_some());
                let ty = (known == [true, true]).then(|| self.types.range_ty(start, end, outer));
                self.expr(start, vars);
                self.expr(end, vars);
                let mut inner = vars.clone();
                inner.insert(var.clone(), ty);
                self.block(body, &mut inner);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter, vars);
                let mut inner = vars.clone();
                inner.insert(var.clone(), None);
                self.block(body, &mut inner);
            }
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => self.scoped(body, vars),
            Stmt::Spawn { body, span } => {
                self.scoped(body, vars);
                if let Some(start) = self.outline(body, *span, vars) {
                    out.extend(start);
                    return;
                }
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
        out.push(stmt);
    }

    fn expr(&mut self, e: &mut Expr, vars: &Vars) {
        match e {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => {}
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs, vars);
                self.expr(rhs, vars);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::TableIndex { key: expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr, vars),
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                args.iter_mut().for_each(|a| self.expr(&mut a.expr, vars));
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver, vars);
                args.iter_mut().for_each(|a| self.expr(&mut a.expr, vars));
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                fields.iter_mut().for_each(|(_, v)| self.expr(v, vars));
            }
            Expr::VecLit { elems, .. } => elems.iter_mut().for_each(|v| self.expr(v, vars)),
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(part) = part {
                        self.expr(part, vars);
                    }
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, vars);
                self.scoped(then_blk, vars);
                self.scoped(else_blk, vars);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                for arm in arms {
                    let mut inner = vars.clone();
                    let outer = |name: &str| lookup(vars, name);
                    for (name, ty) in self.types.pattern_vars(&arm.pattern, scrutinee, &outer) {
                        inner.insert(name.into(), ty);
                    }
                    arm.guard.iter_mut().for_each(|g| self.expr(g, &inner));
                    self.expr(&mut arm.body, &inner);
                }
                self.expr(scrutinee, vars);
            }
            Expr::Handle { body, arms, .. } => {
                self.expr(body, vars);
                for arm in arms {
                    let mut inner = vars.clone();
                    inner.extend(arm.params.iter().map(|p| (p.clone(), None)));
                    self.expr(&mut arm.body, &inner);
                }
            }
            Expr::Closure { params, body, .. } => {
                let mut inner = vars.clone();
                inner.extend(params.iter().map(|p| (p.clone(), None)));
                self.expr(body, &inner);
            }
            Expr::TierRpc { body, .. } => self.scoped(body, vars),
        }
    }

    /// The statements that start a task with this body, which becomes a function.
    fn outline(&mut self, body: &Block, sp: Span, vars: &Vars) -> Option<Vec<Stmt>> {
        let mut used = BTreeSet::new();
        collect_free_vars_block(body, &BTreeSet::new(), &mut used);

        // The words that the parent sends, and the statements that make variables of them again.
        let mut words = Vec::new();
        let mut unpack = Vec::new();
        for (name, ty) in vars.iter().filter(|(name, _)| used.contains(*name)) {
            let ty = ty.as_ref()?;
            let mut word = |value: Expr, ty: &TypeExpr| {
                let nth = Expr::IntLit(words.len() as i128, sp);
                words.push(value);
                let ctx = Expr::Var("__ctx".into(), sp);
                static_call(CTX, ctx_getter(self.types.resolve(ty)), vec![ctx, nth], sp)
            };
            let var = || Expr::Var(name.clone(), sp);
            let value = match self.types.resolve(ty) {
                TypeExpr::Named(of) if self.structs.contains_key(of) => {
                    let fields = self.structs[of].iter().map(|(field, ty)| {
                        let value = Expr::FieldAccess {
                            expr: Box::new(var()),
                            field: field.clone(),
                            span: sp,
                        };
                        (field.clone(), word(value, ty))
                    });
                    Expr::StructLit {
                        name: of.clone(),
                        fields: fields.collect(),
                        span: sp,
                    }
                }
                _ => word(var(), ty),
            };
            unpack.push(Stmt::Let {
                mutable: true,
                name: name.clone(),
                ty: Some(ty.clone()),
                value,
                span: sp,
            });
        }

        let nth = self.workers.len() + 1;
        let worker = format!("__ax_spawn_worker_{nth}");
        let inline = words.len() <= INLINE_WORDS;
        let mut stmts = unpack;
        if !inline {
            let ctx = Expr::Var("__ctx".into(), sp);
            stmts.push(expr_stmt(static_call(CTX, "free", vec![ctx], sp)));
        }
        stmts.extend(body.stmts.iter().cloned());
        stmts.extend(body.tail.iter().map(|tail| expr_stmt((**tail).clone())));
        self.workers.push(FnDef {
            name: worker.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: false,
            is_priv: false,
            origin_module: None,
            params: vec![Param {
                mode: ParamMode::Read,
                name: "__ctx".into(),
                ty: TypeExpr::Named(CTX.into()),
                span: sp,
            }],
            ret_ty: TypeExpr::U64,
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: Block {
                stmts,
                tail: Some(Box::new(Expr::IntLit(0, sp))),
                span: sp,
            },
            span: sp,
        });

        let worker = Expr::Var(worker, sp);
        if inline {
            words.resize(INLINE_WORDS, Expr::IntLit(0, sp));
            words.insert(0, worker);
            return Some(vec![expr_stmt(static_call(
                "Task",
                "spawn_inline",
                words,
                sp,
            ))]);
        }
        let ctx = format!("__ax_sp_ctx_{nth}");
        let size = Expr::IntLit(words.len() as i128, sp);
        let mut start = vec![Stmt::Let {
            mutable: false,
            name: ctx.clone(),
            ty: Some(TypeExpr::Named(CTX.into())),
            value: static_call(CTX, "alloc", vec![size], sp),
            span: sp,
        }];
        let ctx = Expr::Var(ctx, sp);
        for (nth, word) in words.into_iter().enumerate() {
            let args = vec![ctx.clone(), Expr::IntLit(nth as i128, sp), word];
            start.push(expr_stmt(static_call(CTX, "set", args, sp)));
        }
        start.push(expr_stmt(static_call(
            "Task",
            "spawn",
            vec![worker, ctx],
            sp,
        )));
        Some(start)
    }
}

/// The variables that a statement changes.
struct Changed<'e> {
    names: BTreeSet<String>,
    is_channel: &'e dyn Fn(&str) -> bool,
}

impl MutatedVars for Changed<'_> {
    fn rebound(&mut self, name: &str) {
        self.names.insert(name.to_string());
    }

    fn changed_in_place(&mut self, name: &str) {
        self.rebound(name);
    }

    fn is_channel(&self, name: &str) -> bool {
        (self.is_channel)(name)
    }
}

/// Statements of a `parallel` block that have to run one after another.
pub(crate) struct Branch {
    /// With their position in the block.
    stmts: Vec<(usize, Stmt)>,
    /// The spans of the statements. All that the passes make from one statement of the program has
    /// its span, like the `__retain` of a channel and the start of the task that drops it.
    places: BTreeSet<(usize, usize, usize, usize)>,
    pub(crate) uses: BTreeSet<String>,
    pub(crate) sets: BTreeSet<String>,
}

impl Branch {
    fn of(position: usize, mut stmt: Stmt, is_channel: &dyn Fn(&str) -> bool) -> Self {
        let (mut bound, mut free) = (BTreeSet::new(), BTreeSet::new());
        collect_free_vars_stmt(&stmt, &mut bound, &mut free);
        // What it calls can be a closure in a variable.
        let names = free
            .iter()
            .map(|name| name.strip_prefix("fn:").unwrap_or(name));
        let mut uses: BTreeSet<String> = names.map(String::from).collect();
        let mut changed = Changed {
            names: BTreeSet::new(),
            is_channel,
        };
        collect_stmt_mutated_vars(&stmt, &mut changed);
        let mut sets: BTreeSet<String> = changed.names.intersection(&uses).cloned().collect();
        sets.extend(bound.iter().cloned());
        uses.extend(bound);
        Self {
            places: BTreeSet::from([stmt.span_mut().place()]),
            stmts: vec![(position, stmt)],
            uses,
            sets,
        }
    }

    fn depends_on(&self, other: &Self) -> bool {
        !self.uses.is_disjoint(&other.sets)
            || !self.sets.is_disjoint(&other.uses)
            || !self.places.is_disjoint(&other.places)
    }

    fn join(&mut self, other: Self) {
        self.stmts.extend(other.stmts);
        self.stmts.sort_by_key(|(position, _)| *position);
        self.places.extend(other.places);
        self.uses.extend(other.uses);
        self.sets.extend(other.sets);
    }

    /// The value at the end of the block is one more statement.
    pub(crate) fn all(block: &Block, is_channel: &dyn Fn(&str) -> bool) -> Vec<Self> {
        let tail = block.tail.as_ref().map(|value| Stmt::ExprStmt {
            expr: value.as_ref().clone(),
            span: value.span(),
        });
        let mut branches: Vec<Self> = Vec::new();
        for (position, stmt) in block.stmts.iter().cloned().chain(tail).enumerate() {
            let mut branch = Self::of(position, stmt, is_channel);
            let (related, rest) = branches
                .into_iter()
                .partition::<Vec<_>, _>(|other| branch.depends_on(other));
            related.into_iter().for_each(|other| branch.join(other));
            branches = rest;
            branches.push(branch);
        }
        branches.sort_by_key(|branch| branch.stmts[0].0);
        branches
    }

    /// The positions of its statements in the block.
    pub(crate) fn positions(&self) -> impl Iterator<Item = usize> + '_ {
        self.stmts.iter().map(|(position, _)| *position)
    }

    pub(crate) fn block(&self, span: Span) -> Block {
        Block {
            stmts: self.stmts.iter().map(|(_, stmt)| stmt.clone()).collect(),
            tail: None,
            span,
        }
    }
}

/// Whether `block` has a `return`, or a `break` or `continue` of a loop around it.
pub(crate) fn can_leave(block: &mut Block, in_loop: bool) -> bool {
    let tail = block.tail.as_deref_mut();
    block.stmts.iter_mut().any(|stmt| match stmt {
        Stmt::Return { .. } => true,
        Stmt::Break(_) | Stmt::Continue(_) => !in_loop,
        Stmt::Spawn { .. } => false,
        Stmt::ParFor { start, end, .. } => {
            expr_can_leave(start, in_loop) || expr_can_leave(end, in_loop)
        }
        _ => {
            let is_loop = matches!(
                stmt,
                Stmt::While { .. } | Stmt::ForRange { .. } | Stmt::ForIn { .. }
            );
            let mut leaves = false;
            each_stmt_part(stmt, &mut |part| {
                leaves |= match part {
                    Part::Expr(e) => expr_can_leave(e, in_loop),
                    Part::Block(b) => can_leave(b, in_loop || is_loop),
                }
            });
            leaves
        }
    }) || tail.is_some_and(|tail| expr_can_leave(tail, in_loop))
}

fn expr_can_leave(e: &mut Expr, in_loop: bool) -> bool {
    match e {
        Expr::Closure { .. } | Expr::Comptime { .. } => false,
        Expr::Handle { body, .. } => expr_can_leave(body, in_loop),
        _ => {
            let mut leaves = false;
            each_part(e, &mut |part| {
                leaves |= match part {
                    Part::Expr(e) => expr_can_leave(e, in_loop),
                    Part::Block(b) => can_leave(b, in_loop),
                }
            });
            leaves
        }
    }
}

fn lookup(vars: &Vars, name: &str) -> VarTy {
    vars.get(name).cloned()
}

pub(crate) fn collect_free_vars_block(
    blk: &Block,
    bound: &BTreeSet<String>,
    free: &mut BTreeSet<String>,
) {
    let mut local_bound = bound.clone();
    for s in &blk.stmts {
        collect_free_vars_stmt(s, &mut local_bound, free);
    }
    if let Some(t) = &blk.tail {
        collect_free_vars_expr(t, &local_bound, free);
    }
}

/// `collect_free_vars_expr` for `s`. The statements after it see `bound` with what it binds.
pub(crate) fn collect_free_vars_stmt(
    s: &Stmt,
    bound: &mut BTreeSet<String>,
    free: &mut BTreeSet<String>,
) {
    match s {
        Stmt::Let { name, value, .. } => {
            collect_free_vars_expr(value, bound, free);
            bound.insert(name.clone());
        }
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Var(v, _) | LValue::Field { base: v, .. } => {
                    if !bound.contains(v) {
                        free.insert(v.clone());
                    }
                }
                LValue::Index { base, index, .. } => {
                    if !bound.contains(base) {
                        free.insert(base.clone());
                    }
                    collect_free_vars_expr(index, bound, free);
                }
                LValue::TableField { key, .. } => collect_free_vars_expr(key, bound, free),
            }
            collect_free_vars_expr(value, bound, free);
        }
        Stmt::ExprStmt { expr, .. } => collect_free_vars_expr(expr, bound, free),
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => collect_free_vars_expr(v, bound, free),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(then_blk, bound, free);
            if let Some(eb) = else_blk {
                collect_free_vars_block(eb, bound, free);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(body, bound, free);
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        }
        | Stmt::ParFor {
            var,
            start,
            end,
            body,
            ..
        } => {
            if let Stmt::ParFor {
                reduce: Some((total, _)),
                ..
            } = s
                && !bound.contains(total)
            {
                free.insert(total.clone());
            }
            collect_free_vars_expr(start, bound, free);
            collect_free_vars_expr(end, bound, free);
            let mut lb = bound.clone();
            lb.insert(var.clone());
            collect_free_vars_block(body, &lb, free);
        }
        Stmt::ForIn {
            var, iter, body, ..
        } => {
            collect_free_vars_expr(iter, bound, free);
            let mut lb = bound.clone();
            lb.insert(var.clone());
            collect_free_vars_block(body, &lb, free);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            collect_free_vars_block(body, bound, free);
        }
        Stmt::Return { value: None, .. }
        | Stmt::Fail { message: None, .. }
        | Stmt::Break(_)
        | Stmt::Continue(_) => {}
    }
}

/// Adds the names in `e` that it does not bind itself to `free`, and `fn:name` for what it calls.
pub(crate) fn collect_free_vars_expr(
    e: &Expr,
    bound: &BTreeSet<String>,
    free: &mut BTreeSet<String>,
) {
    match e {
        Expr::Var(v, _) => {
            if !bound.contains(v) {
                free.insert(v.clone());
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            let is_builtin = matches!(
                receiver.as_str(),
                "Vec"
                    | "Map"
                    | "StrMap"
                    | "Channel"
                    | "Tensor"
                    | "StrBuf"
                    | "Str"
                    | crate::verify::builtins::TEXT
                    | "Fs"
                    | "Net"
                    | "Gpu"
                    | "Arena"
                    | "Mem"
                    | "Console"
                    | CTX
                    | "Task"
            ) || receiver.starts_with("Vec<")
                || receiver.starts_with("Map<")
                || receiver.starts_with("Channel<");
            if !is_builtin && !bound.contains(receiver) {
                free.insert(receiver.clone());
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            collect_free_vars_expr(receiver, bound, free);
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Call { callee, args, .. } => {
            if !bound.contains(callee) {
                free.insert(format!("fn:{callee}"));
            }
            for a in args {
                collect_free_vars_expr(&a.expr, bound, free);
            }
        }
        Expr::Closure { params, body, .. } => {
            let mut inner = bound.clone();
            inner.extend(params.iter().cloned());
            collect_free_vars_expr(body, &inner, free);
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_free_vars_expr(lhs, bound, free);
            collect_free_vars_expr(rhs, bound, free);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. }
        | Expr::Comptime { expr: x, .. }
        | Expr::Try { expr: x, .. }
        | Expr::Old(x, _) => collect_free_vars_expr(x, bound, free),
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_free_vars_expr(el, bound, free);
            }
        }
        Expr::TableIndex { table, key, .. } => {
            if !bound.contains(table) {
                free.insert(table.clone());
            }
            collect_free_vars_expr(key, bound, free);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_free_vars_expr(v, bound, free);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_free_vars_expr(ex, bound, free);
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_free_vars_expr(cond, bound, free);
            collect_free_vars_block(then_blk, bound, free);
            collect_free_vars_block(else_blk, bound, free);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_free_vars_expr(scrutinee, bound, free);
            for a in arms {
                let mut ab = bound.clone();
                fn add_pat_binds(pat: &Pattern, ab: &mut BTreeSet<String>) {
                    match pat {
                        Pattern::Bind(n) | Pattern::Variant { bind: Some(n), .. } => {
                            ab.insert(n.clone());
                        }
                        Pattern::Tuple(ps) | Pattern::Or(ps) => {
                            for p in ps {
                                add_pat_binds(p, ab);
                            }
                        }
                        _ => {}
                    }
                }
                add_pat_binds(&a.pattern, &mut ab);
                if let Some(g) = &a.guard {
                    collect_free_vars_expr(g, &ab, free);
                }
                collect_free_vars_expr(&a.body, &ab, free);
            }
        }
        Expr::Handle { body, arms, .. } => {
            collect_free_vars_expr(body, bound, free);
            for arm in arms {
                let mut inner = bound.clone();
                inner.extend(arm.params.iter().cloned());
                collect_free_vars_expr(&arm.body, &inner, free);
            }
        }
        Expr::TierRpc { body, .. } => collect_free_vars_block(body, bound, free),
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Hole { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number of branches of `parallel { code }` after all passes.
    fn branches(code: &str) -> usize {
        let source = format!(
            "module m
             struct P {{ x: u64, y: u64 }}
             fn eat(take v: Vec<u64>, c: Channel<u64>) {{ c.send(v.len()); }}
             fn three(a: u64, b: unit, v: Vec<u64>) -> u64 {{ a + v.len() }}
             fn main() {{
                 let c = Channel<u64>.new(); let d = Channel<u64>.new();
                 let v = [1, 2]; let mut rows = [new P {{ x: 1, y: 2 }}];
                 parallel {{ {code} }}
             }}"
        );
        let mut module = crate::parser::parse_module(&source).unwrap();
        crate::opt::mono::specialize_module(&mut module);
        let main = module.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == "main" => Some(&f.body),
            _ => None,
        });
        let body = main.unwrap().stmts.iter().find_map(|stmt| match stmt {
            Stmt::Parallel { body, .. } => Some(body),
            _ => None,
        });
        Branch::all(body.unwrap(), &|name| matches!(name, "c" | "d")).len()
    }

    #[test]
    fn what_the_passes_make_of_one_statement_stays_in_one_branch() {
        for (code, count) in [
            ("spawn { c.send(7); }", 1),
            ("spawn { c.send(7); d.send(8); }", 1),
            ("spawn { eat(take v, c); }", 1),
            ("let k = c.len(); spawn { c.send(k); }", 1),
            ("spawn { c.send(7); } spawn { d.send(8); } d.send(9);", 3),
            ("rows.push(new P { x: c.recv(), y: c.recv() });", 1),
            ("rows.push(new P { x: c.recv(), y: c.recv() })", 1),
            (
                "rows[0] = new P { x: c.recv(), y: c.recv() }; d.send(9);",
                2,
            ),
            (
                "let r = [new P { x: c.recv(), y: c.recv() }]; d.send(9);",
                2,
            ),
            ("three(c.recv(), c.send(5), [c.recv()]);", 1),
        ] {
            assert_eq!(branches(code), count, "{code}");
        }
    }
}
