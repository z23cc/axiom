//! What a piece of code can change in its surroundings.
//!
//! A proof that forgets a change proves things that are false, so the walk below names every
//! kind of statement and expression: a new one does not compile until it is handled here.

use super::expr_ty::{base_name, DeclaredTypes};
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
        self.changes_receiver |= f
            .params
            .first()
            .is_some_and(|p| p.name == "self" && p.mode == ParamMode::Mut);
        self.uses.extend(f.uses.iter().cloned());
    }
}

/// The variable that owns the place `e` denotes.
pub(crate) fn root_var(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(name, _) => Some(name),
        Expr::FieldAccess { expr, .. } => root_var(expr),
        _ => None,
    }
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

    /// What a call of `f` may change by its signature. The variables are its own parameters.
    pub(super) fn of_signature(&self, f: &FnDef) -> Effects {
        let mut out = Effects::default();
        let changed = f.params.iter().filter(|p| p.mode == ParamMode::Mut);
        out.vars.extend(changed.map(|p| p.name.clone()));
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

    fn mut_args(args: &[CallArg], out: &mut Effects) {
        for arg in args.iter().filter(|a| a.mode == ParamMode::Mut) {
            out.vars.extend(root_var(&arg.expr).map(String::from));
        }
    }

    fn method_call(
        &self,
        receiver: &str,
        receiver_ty: Option<&TypeExpr>,
        method: &str,
        args: &[CallArg],
        out: &mut Effects,
    ) {
        Self::mut_args(args, out);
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
                !op.module && op.owner != super::builtins::TABLE && op.name == method && op.mutates
            })
        {
            out.vars.insert(receiver.to_string());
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
        }
        out.vars.append(&mut inner.vars);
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
            Stmt::Let { value, .. } => self.expr(value, out),
            Stmt::Assign { target, value, .. } => {
                self.expr(value, out);
                match target {
                    LValue::Var(name, _) | LValue::Field { base: name, .. } => {
                        out.vars.insert(name.clone());
                    }
                    LValue::Index { base, index, .. } => {
                        self.expr(index, out);
                        out.vars.insert(base.clone());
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
                }
            }
            Expr::Call { callee, args, .. } => {
                for arg in args {
                    self.expr(&arg.expr, out);
                }
                Self::mut_args(args, out);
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
                }
                let root = root_var(receiver).unwrap_or("");
                self.method_call(root, None, method, args, out);
            }
            Expr::TierRpc { body, .. } => self.block(body, out),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, out);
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
            let entry = graph.edges.entry(format!("{kind}:{}", f.name)).or_default();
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
        graph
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

    /// The calls that send a message or start a task, also through other functions: what is
    /// allocated for them can be in use after they return.
    pub(crate) fn calls_that_share_memory(&self) -> BTreeSet<String> {
        let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (caller, callees) in &self.edges {
            for callee in callees {
                callers.entry(callee).or_default().push(caller);
            }
        }
        let mut found = BTreeSet::new();
        let mut stack = vec![SPAWN, "method:send"];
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
            if let Some(nexts) = self.edges.get(node) {
                for next in nexts {
                    if is_target(next) {
                        return true;
                    }
                    stack.push(next.as_str());
                }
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
