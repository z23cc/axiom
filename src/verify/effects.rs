//! What a piece of code can change in its surroundings.
//!
//! A proof that forgets a change proves things that are false, so the walk below names every
//! kind of statement and expression: a new one does not compile until it is handled here.

use super::expr_ty::{DeclaredTypes, base_name};
use super::smt::index::{Node, walk_block};
use crate::ast::*;
use crate::opt::concurrent::collect_free_vars_block;
use std::collections::{BTreeMap, BTreeSet};

/// The number of rows of a table, as one of its columns. No field can have this name.
pub(super) const ROWS: &str = "len()";

/// Variables and table columns that may hold a new value afterwards. Names bound inside the
/// code are included when that cannot be told apart cheaply, which only makes a proof harder.
#[derive(Debug, Default)]
pub(super) struct Effects {
    pub(super) vars: BTreeSet<String>,
    /// The variables through which the content of a container may change, which each other name
    /// of that container sees. The name is empty if it is not known.
    pub(super) contents: BTreeSet<String>,
    /// The variables that a call takes. It has the containers in them, and a copy of the rest.
    pub(super) taken: BTreeSet<String>,
    /// The places whose containers can have one more name afterwards.
    pub(super) named: Vec<Expr>,
    /// A call may rebind one mutable argument to a container in another.
    pub(super) aliases: Vec<Vec<String>>,
    /// The names bound inside the code.
    pub(super) bound: BTreeSet<String>,
    /// (table, field)
    pub(super) columns: BTreeSet<(String, String)>,
    /// Whether an operation of a declared effect runs. Its handler is chosen by a caller, and
    /// may write any table.
    pub(super) runs_handler: bool,
}

/// By the name of the type without its arguments, and the name of the method.
pub(super) type MethodTable = BTreeMap<(String, String), MethodEffects>;

#[derive(Debug, Default)]
pub(super) struct MethodEffects {
    changes_receiver: bool,
    uses: BTreeSet<String>,
}

impl MethodEffects {
    pub(super) fn include(&mut self, f: &FnDef) {
        self.changes_receiver |= changes_receiver(f);
        self.uses.extend(f.uses.iter().cloned());
    }
}

fn changes_receiver(method: &FnDef) -> bool {
    let first = method.params.first();
    first.is_some_and(|p| p.name == "self" && p.mode == ParamMode::Mut)
}

/// The variable that owns the place `e` denotes.
pub(crate) fn root_var(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(name, _) => Some(name),
        Expr::FieldAccess { expr, .. } => root_var(expr),
        _ => None,
    }
}

/// Calls `visit` with each variable and field whose value, or a part of it, `expr` can give.
/// Any other expression makes a new value or reads one from a container.
pub(crate) fn for_each_place(expr: &Expr, visit: &mut dyn FnMut(&Expr)) {
    let mut of_block = |block: &Block| {
        if let Some(tail) = &block.tail {
            for_each_place(tail, visit);
        }
    };
    match expr {
        Expr::Var(..) | Expr::FieldAccess { .. } => visit(expr),
        Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } | Expr::Try { expr, .. } => {
            for_each_place(expr, visit);
        }
        Expr::Call { callee, args, .. } if matches!(callee.as_str(), "secret" | "taint") => {
            args.iter().for_each(|a| for_each_place(&a.expr, visit));
        }
        Expr::TierRpc { body, .. } => of_block(body),
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            of_block(then_blk);
            of_block(else_blk);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            for_each_place(scrutinee, visit);
            arms.iter().for_each(|arm| for_each_place(&arm.body, visit));
        }
        _ => {}
    }
}

/// Whether nothing else has a name for the containers in the value of `expr`. Tier 0 makes sure
/// that no function returns what it only borrowed.
fn is_unnamed(expr: &Expr) -> bool {
    match expr {
        Expr::VecLit { .. } => true,
        Expr::Call { callee, .. } => !matches!(callee.as_str(), "secret" | "taint"),
        Expr::MethodCall { method, args, .. } => {
            args.iter().all(|a| root_var(&a.expr).is_none())
                && matches!(method.as_str(), "new" | "with_capacity")
        }
        _ => false,
    }
}

/// Whether the body of `f` can change the value of its parameter `p`. It can change a container
/// in it through every name that the container gets.
fn body_changes(f: &FnDef, p: &Param, methods: &MethodTable, types: &DeclaredTypes) -> bool {
    let scan = EffectScan {
        fns: &BTreeMap::new(),
        tables: &BTreeMap::new(),
        methods,
        types,
    };
    let mut effects = Effects::default();
    scan.block(&f.body, &mut effects);
    // What is of an unknown type can have a container.
    let has_container = |place: &Expr| {
        let ty = types.expr_ty(place, &|name| (*name == p.name).then(|| Some(p.ty.clone())));
        ty.is_none_or(|ty| types.has_part(&ty, &|part| types.is_container(part)))
    };
    let is_p = |place: &&Expr| root_var(place) == Some(&p.name);
    effects.vars.contains(&p.name)
        || effects.taken.contains(&p.name) && has_container(&Expr::Var(p.name.clone(), p.span))
        || effects.named.iter().filter(is_p).any(has_container)
}

/// The parameters that a function with an `ensures` takes and changes. The callers depend on them,
/// although the contract does not tell them.
pub(crate) fn changed_takes(m: &Module) -> Vec<String> {
    let takes = m.items.iter().filter_map(|item| match item {
        Item::Fn(f) if !f.ensures.is_empty() => Some(f),
        _ => None,
    });
    let takes = takes.flat_map(|f| f.params.iter().map(move |p| (f, p)));
    let takes: Vec<_> = takes.filter(|(_, p)| p.mode == ParamMode::Take).collect();
    if takes.is_empty() {
        return Vec::new();
    }
    let (types, methods) = (DeclaredTypes::of(m), method_table(m));
    let changed = takes.iter();
    let changed = changed.filter(|(f, p)| body_changes(f, p, &methods, &types));
    let names = changed.map(|(f, p)| format!("{}.{}", f.name, p.name));
    names.collect()
}

pub(super) fn method_table(m: &Module) -> MethodTable {
    let mut methods = MethodTable::new();
    for item in &m.items {
        if let Item::Impl(i) = item {
            for f in &i.methods {
                let key = (base_name(&i.target_ty).to_string(), f.name.clone());
                methods.entry(key).or_default().include(f);
            }
        }
    }
    methods
}

pub(super) struct EffectScan<'a> {
    pub(super) fns: &'a BTreeMap<String, FnDef>,
    pub(super) tables: &'a BTreeMap<String, TableDef>,
    pub(super) methods: &'a MethodTable,
    pub(super) types: &'a DeclaredTypes,
}

impl EffectScan<'_> {
    pub(super) fn of_loop(&self, cond: &Expr, body: &Block) -> Effects {
        let mut out = Effects::default();
        self.expr(cond, &mut out);
        self.block(body, &mut out);
        out
    }

    /// The effects of a method call itself, without those of evaluating its arguments.
    /// `receiver_ty` is the type of the receiver if that is a variable of known type.
    pub(super) fn of_method_call(
        &self,
        receiver: &str,
        receiver_ty: Option<&TypeExpr>,
        method: &str,
        args: &[CallArg],
    ) -> Effects {
        let mut out = Effects::default();
        self.method_call(receiver, receiver_ty, method, args, &mut out);
        out
    }

    /// What a call of `f` may change by its signature. The variables are its own parameters: `f`
    /// can also change a value that it took, and its `ensures` names the changed one.
    pub(super) fn of_signature(&self, f: &FnDef) -> Effects {
        let mut out = Effects::default();
        let changed = f.params.iter().filter(|p| match p.mode {
            ParamMode::Read => false,
            ParamMode::Mut => true,
            // The callers have what the body does in their cache keys, through `changed_takes`.
            ParamMode::Take => body_changes(f, p, self.methods, self.types),
        });
        out.vars.extend(changed.map(|p| p.name.clone()));
        let names = f
            .params
            .iter()
            .filter(|p| p.mode != ParamMode::Read)
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
        if names.len() > 1 {
            out.aliases.push(names);
        }
        self.uses(&f.uses, &mut out);
        out
    }

    fn uses<'u>(&self, uses: impl IntoIterator<Item = &'u String>, out: &mut Effects) {
        for name in uses {
            self.whole_table(name, out);
            out.runs_handler |= self.types.is_effect(name);
        }
    }

    fn whole_table(&self, name: &str, out: &mut Effects) {
        let Some(table) = self.tables.get(name) else {
            return;
        };
        let fields = table.fields.iter().map(|field| field.name.as_str());
        for column in fields.chain([ROWS]) {
            out.columns.insert((name.to_string(), column.to_string()));
        }
    }

    fn mut_args(args: &[CallArg], receiver: Option<&str>, out: &mut Effects) {
        let mut names = Vec::from_iter(receiver.map(String::from));
        for arg in args.iter().filter(|a| a.mode != ParamMode::Read) {
            let root = root_var(&arg.expr);
            let changed = match arg.mode {
                ParamMode::Take => &mut out.taken,
                _ => &mut out.vars,
            };
            names.extend(root.map(String::from));
            changed.extend(root.map(String::from));
            out.contents.insert(root.unwrap_or("").into());
        }
        if names.len() > 1 {
            out.aliases.push(names);
        }
    }

    /// Notes that a place keeps `value`, so that its containers have one more name.
    fn keep(value: &Expr, out: &mut Effects) {
        for_each_place(value, &mut |place| out.named.push(place.clone()));
    }

    fn method_call(
        &self,
        receiver: &str,
        receiver_ty: Option<&TypeExpr>,
        method: &str,
        args: &[CallArg],
        out: &mut Effects,
    ) {
        Self::mut_args(args, Some(receiver), out);
        if self.tables.contains_key(receiver) {
            if method != "reserve"
                && super::builtins::lookup(super::builtins::TABLE, method, false)
                    .is_some_and(|op| op.mutates)
            {
                self.whole_table(receiver, out);
            }
            return;
        }
        out.runs_handler |= self.types.is_effect(receiver);
        let owner = receiver_ty.and_then(|ty| match self.types.resolve(ty) {
            TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _) => Some(base_name(owner)),
            _ => None,
        });
        let known = owner.and_then(|o| self.methods.get(&(o.to_string(), method.to_string())));
        if known.is_none()
            && !receiver.is_empty()
            && super::builtins::OPS.iter().any(|op| {
                !op.module
                    && op.owner != super::builtins::TABLE
                    && op.name == source_method(method)
                    && op.mutates
            })
        {
            out.vars.insert(receiver.to_string());
            out.contents.insert(receiver.to_string());
        }
        // Without the type of the receiver it can be any method of this name.
        let same_name = self.methods.iter().filter(|((_, name), _)| name == method);
        let candidates: Vec<&MethodEffects> = match known {
            Some(effects) => vec![effects],
            None => same_name.map(|(_, effects)| effects).collect(),
        };
        for effects in candidates {
            if effects.changes_receiver {
                out.vars.insert(receiver.to_string());
                out.contents.insert(receiver.to_string());
            }
            self.uses(&effects.uses, out);
        }
    }

    /// `scan`, minus a change of `name`, which is bound for that code only.
    fn binding(&self, name: Option<&String>, out: &mut Effects, scan: impl FnOnce(&mut Effects)) {
        let mut inner = Effects::default();
        scan(&mut inner);
        if let Some(name) = name {
            inner.vars.remove(name);
            inner.bound.insert(name.clone());
        }
        out.vars.append(&mut inner.vars);
        out.taken.append(&mut inner.taken);
        out.named.append(&mut inner.named);
        out.aliases.append(&mut inner.aliases);
        out.contents.append(&mut inner.contents);
        out.bound.append(&mut inner.bound);
        out.columns.append(&mut inner.columns);
        out.runs_handler |= inner.runs_handler;
    }

    fn block(&self, block: &Block, out: &mut Effects) {
        for stmt in &block.stmts {
            self.stmt(stmt, out);
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, out);
        }
    }

    fn stmt(&self, stmt: &Stmt, out: &mut Effects) {
        match stmt {
            Stmt::Let { name, value, .. } => {
                self.expr(value, out);
                Self::keep(value, out);
                out.bound.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(value, out);
                Self::keep(value, out);
                match target {
                    LValue::Var(name, span)
                    | LValue::Field {
                        base: name, span, ..
                    } => {
                        out.vars.insert(name.clone());
                        if !is_unnamed(value) {
                            out.named.push(Expr::Var(name.clone(), *span));
                        }
                    }
                    LValue::Index { base, index, .. } => {
                        self.expr(index, out);
                        out.vars.insert(base.clone());
                        out.contents.insert(base.clone());
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        self.expr(key, out);
                        out.columns.insert((table.clone(), field.clone()));
                    }
                }
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                if let Some(value) = value {
                    self.expr(value, out);
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, out);
                self.block(then_blk, out);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond, out);
                self.block(body, out);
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
                self.expr(start, out);
                self.expr(end, out);
                self.binding(Some(var), out, |out| self.block(body, out));
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter, out);
                self.binding(Some(var), out, |out| self.block(body, out));
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body, out)
            }
            Stmt::ExprStmt { expr, .. } => self.expr(expr, out),
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn expr(&self, e: &Expr, out: &mut Effects) {
        match e {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => {}
            Expr::Old(expr, _)
            | Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::TableIndex { key: expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Closure { body: expr, .. } => self.expr(expr, out),
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs, out);
                self.expr(rhs, out);
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, value) in fields {
                    self.expr(value, out);
                    Self::keep(value, out);
                }
            }
            Expr::Call { callee, args, .. } => {
                for arg in args {
                    self.expr(&arg.expr, out);
                }
                Self::mut_args(args, None, out);
                if let Some(f) = self.fns.get(callee) {
                    self.uses(&f.uses, out);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                for arg in args {
                    self.expr(&arg.expr, out);
                    // The receiver can keep it, as in `v.push(x)`.
                    Self::keep(&arg.expr, out);
                }
                // A name bound inside the code can have another type than the one outside.
                self.method_call(receiver, None, method, args, out);
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                self.expr(receiver, out);
                for arg in args {
                    self.expr(&arg.expr, out);
                    Self::keep(&arg.expr, out);
                }
                let root = root_var(receiver).unwrap_or("");
                self.method_call(root, None, method, args, out);
            }
            Expr::TierRpc { body, .. } => self.block(body, out),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, out);
                // A pattern can name a part of it.
                Self::keep(scrutinee, out);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, out);
                    }
                    self.expr(&arm.body, out);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, out);
                self.block(then_blk, out);
                self.block(else_blk, out);
            }
            Expr::Handle { body, arms, .. } => {
                self.expr(body, out);
                for arm in arms {
                    self.expr(&arm.body, out);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(expr) = part {
                        self.expr(expr, out);
                    }
                }
            }
            Expr::VecLit { elems, .. } => {
                for elem in elems {
                    self.expr(elem, out);
                    Self::keep(elem, out);
                }
            }
        }
    }
}

/// The node that code reaches when it starts a task.
const SPAWN: &str = "spawn";

/// The node that code reaches when it calls the method of a name, which can be a table.
fn named_call(receiver: &str, method: &str) -> String {
    format!("on:{receiver}.{method}")
}

/// Static call graph across top-level functions and `impl` methods, used to detect indirect
/// (mutual) recursion that single-function `decreases` proofs cannot verify modularly.
#[derive(Debug, Default)]
pub(crate) struct CallGraph {
    edges: BTreeMap<String, BTreeSet<String>>,
    /// The calls in contracts, loop invariants and measures. Only the interpreter runs those.
    clauses: BTreeMap<String, BTreeSet<String>>,
    /// The nodes with a `while` that has no measure.
    open: BTreeSet<String>,
    /// The functions with a measure, which counts their calls of themselves.
    measured: BTreeSet<String>,
}

impl CallGraph {
    pub(crate) fn build(m: &Module) -> Self {
        let mut graph = Self::default();
        let fns = m.items.iter().filter_map(|item| match item {
            Item::Fn(f) => Some(f.name.as_str()),
            _ => None,
        });
        let fns: BTreeSet<&str> = fns.collect();
        let mut add = |kind: &str, f: &FnDef| {
            let node = format!("{kind}:{}", f.name);
            graph.add_clauses(&node, f);
            let entry = graph.edges.entry(node).or_default();
            collect_block_calls(&f.body, entry);
            // Who gets a function as a value can call it.
            let mut names = BTreeSet::new();
            let params = f.params.iter().map(|p| p.name.clone()).collect();
            collect_free_vars_block(&f.body, &params, &mut names);
            let values = names.iter().filter(|name| fns.contains(name.as_str()));
            entry.extend(values.map(|name| format!("fn:{name}")));
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => add("fn", f),
                Item::Impl(im) => im.methods.iter().for_each(|f| add("method", f)),
                _ => {}
            }
        }
        for item in &m.items {
            if let Item::TypeAlias(t) = item {
                let calls = graph.clauses.entry(format!("type:{}", t.name)).or_default();
                collect_expr_calls(&t.predicate, calls);
            }
        }
        graph
    }

    fn add_clauses(&mut self, node: &str, f: &FnDef) {
        let mut calls = BTreeSet::new();
        let contract = f.requires.iter().chain(&f.ensures).chain(&f.decreases);
        contract.for_each(|clause| collect_expr_calls(clause, &mut calls));
        walk_block(&f.body, &mut |part| {
            if let Node::Stmt(Stmt::While {
                invariants,
                decreases,
                ..
            }) = part
            {
                let clauses = invariants.iter().chain(decreases);
                clauses.for_each(|clause| collect_expr_calls(clause, &mut calls));
                if decreases.is_none() {
                    self.open.insert(node.into());
                }
            }
        });
        self.clauses.entry(node.into()).or_default().extend(calls);
        if f.decreases.is_some() {
            self.measured.insert(node.into());
        }
    }

    /// The nodes that the code and the clauses of `node` call.
    fn callees<'g>(&'g self, node: &str) -> impl Iterator<Item = &'g String> + use<'g> {
        let of = [self.edges.get(node), self.clauses.get(node)];
        of.into_iter().flatten().flatten()
    }

    /// Whether every run of the function `name` ends, if the measures in the module are right: no
    /// loop without one, and no recursion but the one that a function measures itself.
    pub(super) fn ends(&self, name: &str) -> bool {
        self.node_ends(&format!("fn:{name}"))
    }

    fn node_ends(&self, start: &str) -> bool {
        let is_endless = |node: &str| {
            // A node of methods stands for all types with that name, so it has no one measure.
            let measured = node.starts_with("fn:") && self.measured.contains(node);
            self.open.contains(node)
                || self.callees(node).any(|next| match next == node {
                    true => !measured,
                    false => self.can_reach(next, node),
                })
        };
        !is_endless(start) && !self.reaches(start, is_endless)
    }

    /// Whether the function `name` has no measure, and one of its clauses calls it again.
    pub(super) fn clause_calls_itself(&self, name: &str) -> bool {
        let node = format!("fn:{name}");
        let mut calls = self.clauses.get(&node).into_iter().flatten();
        !self.measured.contains(&node) && calls.any(|c| *c == node || self.can_reach(c, &node))
    }

    /// The functions that a clause calls, also through others, and that need not end.
    pub(crate) fn endless_in_clauses(&self) -> BTreeSet<&str> {
        let mut found = BTreeSet::new();
        let mut todo: Vec<&String> = self.clauses.values().flatten().collect();
        let mut seen = BTreeSet::new();
        while let Some(node) = todo.pop() {
            if seen.insert(node) {
                todo.extend(self.callees(node));
                if !self.node_ends(node) {
                    found.insert(node.as_str());
                }
            }
        }
        found
    }

    pub(crate) fn calls_method(&self, name: &str) -> bool {
        let method = format!("method:{name}");
        self.edges.values().any(|callees| callees.contains(&method))
    }

    pub(super) fn fn_can_reach(&self, from_fn: &str, target_fn: &str) -> bool {
        self.can_reach(&format!("fn:{from_fn}"), &format!("fn:{target_fn}"))
    }

    pub(super) fn method_can_reach(&self, method: &str, target_fn: &str) -> bool {
        self.can_reach(&format!("method:{method}"), &format!("fn:{target_fn}"))
    }

    fn callers(&self) -> BTreeMap<&str, Vec<&str>> {
        let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (caller, callees) in &self.edges {
            for callee in callees {
                callers.entry(callee).or_default().push(caller);
            }
        }
        callers
    }

    /// Functions whose callees are all known, in callee-first order. A cycle
    /// or an unresolved function call leaves its callers pending as well.
    pub(crate) fn functions_bottom_up(&self) -> Vec<&str> {
        let callers = self.callers();
        let mut pending = BTreeMap::new();
        let mut ready = Vec::new();
        for (node, calls) in &self.edges {
            if node.starts_with("fn:") {
                let count = calls.iter().filter(|c| c.starts_with("fn:")).count();
                if count == 0 {
                    ready.push(node.as_str());
                } else {
                    pending.insert(node.as_str(), count);
                }
            }
        }
        let mut order = Vec::new();
        while let Some(node) = ready.pop() {
            order.push(&node[3..]);
            for &caller in callers.get(node).into_iter().flatten() {
                if let Some(count) = pending.get_mut(caller) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(caller);
                    }
                }
            }
        }
        order
    }

    /// A callee also uses its caller's arena. Exclude calls that can send memory
    /// to another task or run a resource destructor, even indirectly.
    pub(crate) fn arena_barriers(&self, drops: &BTreeSet<String>) -> BTreeSet<String> {
        let callers = self.callers();
        let mut found = BTreeSet::new();
        let mut stack = vec![SPAWN, "method:send"];
        stack.extend(drops.iter().map(String::as_str));
        while let Some(node) = stack.pop() {
            if found.insert(node.to_string()) {
                stack.extend(callers.get(node).into_iter().flatten());
            }
        }
        found
    }

    /// Whether the function at the node `start` assigns a column or runs a method that `changes`
    /// its receiver, also through other functions.
    pub(super) fn changes_table(&self, start: &str, changes: impl Fn(&str, &str) -> bool) -> bool {
        self.reaches(start, |node| {
            let call = node.strip_prefix("on:").and_then(|n| n.rsplit_once('.'));
            call.is_some_and(|(receiver, method)| changes(receiver, method))
        })
    }

    fn can_reach(&self, start: &str, target: &str) -> bool {
        self.reaches(start, |node| node == target)
    }

    fn reaches(&self, start: &str, is_target: impl Fn(&str) -> bool) -> bool {
        let mut seen = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            for next in self.callees(node) {
                if is_target(next) {
                    return true;
                }
                stack.push(next.as_str());
            }
        }
        false
    }
}

pub(crate) fn collect_block_calls(block: &Block, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_stmt_calls(stmt, out);
    }
    if let Some(tail) = &block.tail {
        collect_expr_calls(tail, out);
    }
}

fn collect_stmt_calls(stmt: &Stmt, out: &mut BTreeSet<String>) {
    match stmt {
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
            collect_expr_calls(value, out);
        }
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Index { index: e, .. } => collect_expr_calls(e, out),
                LValue::TableField { table, key, .. } => {
                    out.insert(named_call(table, "="));
                    collect_expr_calls(key, out);
                }
                LValue::Var(..) | LValue::Field { .. } => {}
            }
            collect_expr_calls(value, out);
        }
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
            if let Some(v) = value {
                collect_expr_calls(v, out);
            }
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_calls(cond, out);
            collect_block_calls(then_blk, out);
            if let Some(eb) = else_blk {
                collect_block_calls(eb, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_expr_calls(cond, out);
            collect_block_calls(body, out);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            collect_expr_calls(start, out);
            collect_expr_calls(end, out);
            collect_block_calls(body, out);
        }
        Stmt::ForIn { iter, body, .. } => {
            collect_expr_calls(iter, out);
            collect_block_calls(body, out);
        }
        Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => collect_block_calls(body, out),
        Stmt::Spawn { body, .. } => {
            out.insert(SPAWN.into());
            collect_block_calls(body, out);
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

pub(crate) fn collect_expr_calls(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
        Expr::Old(inner, _)
        | Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::TableIndex { key: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Comptime { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::Closure { body: inner, .. } => collect_expr_calls(inner, out),
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_calls(lhs, out);
            collect_expr_calls(rhs, out);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, value) in fields {
                collect_expr_calls(value, out);
            }
        }
        Expr::Call { callee, args, .. } => {
            out.insert(format!("fn:{callee}"));
            for arg in args {
                collect_expr_calls(&arg.expr, out);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            out.insert(format!("method:{method}"));
            out.insert(named_call(receiver, method));
            for arg in args {
                collect_expr_calls(&arg.expr, out);
            }
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            collect_expr_calls(receiver, out);
            out.insert(format!("method:{method}"));
            for arg in args {
                collect_expr_calls(&arg.expr, out);
            }
        }
        Expr::TierRpc { body, .. } => collect_block_calls(body, out),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_calls(scrutinee, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_calls(guard, out);
                }
                collect_expr_calls(&arm.body, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_calls(cond, out);
            collect_block_calls(then_blk, out);
            collect_block_calls(else_blk, out);
        }
        Expr::Handle { body, arms, .. } => {
            collect_expr_calls(body, out);
            for arm in arms {
                collect_expr_calls(&arm.body, out);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(expr) = part {
                    collect_expr_calls(expr, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for elem in elems {
                collect_expr_calls(elem, out);
            }
        }
    }
}
