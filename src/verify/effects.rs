//! What a piece of code can change in its surroundings.
//!
//! A proof that forgets a change proves things that are false, so the walk below names every
//! kind of statement and expression: a new one does not compile until it is handled here.

use super::expr_ty::{base_name, DeclaredTypes};
use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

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
fn root_var(e: &Expr) -> Option<&str> {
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
        for field in self.tables.get(name).into_iter().flat_map(|t| &t.fields) {
            out.columns.insert((name.to_string(), field.name.clone()));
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
            // A new row does not change the rows a proof can already name.
            if !matches!(method, "insert" | "len" | "sum" | "exists" | "reserve") {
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
            Expr::TierRpc { body, .. } => self.block(body, out),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, out);
                for arm in arms {
                    let bound = match &arm.pattern {
                        Pattern::Bind(name) => Some(name),
                        Pattern::Variant { bind, .. } => bind.as_ref(),
                        Pattern::Wildcard | Pattern::Int(_) | Pattern::Bool(_) => None,
                    };
                    self.binding(bound, out, |out| {
                        if let Some(guard) = &arm.guard {
                            self.expr(guard, out);
                        }
                        self.expr(&arm.body, out);
                    });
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
