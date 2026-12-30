//! Gives each variable of a function a name of its own, so that the passes after this one can
//! compare names without looking at scopes.

use crate::ast::*;
use crate::opt::generic_fns::{lookup, Env};
use crate::verify::expr_ty::{hides_fn, DeclaredTypes};
use std::collections::{BTreeMap, BTreeSet};

/// Renames each variable that has the name of another variable of its function or of an item of the
/// module. Parameters keep their names, because callers and contracts can use them.
pub(crate) fn give_unique_names(m: &mut Module) {
    let types = DeclaredTypes::of(m);
    let mut items = Items::default();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                items.fns.insert(f.name.clone());
            }
            Item::ExternFn(f) => {
                items.fns.insert(f.name.clone());
            }
            Item::Table(t) => {
                items.tables.insert(t.name.clone());
            }
            Item::Impl(im) => {
                for f in &im.methods {
                    if f.params.first().is_none_or(|p| p.name != "self") {
                        let method = (im.target_ty.clone(), f.name.clone());
                        items.static_methods.insert(method);
                    }
                }
            }
            _ => {}
        }
    }
    let rename = |body: &mut Block, params: &[Param]| {
        let mut names = Names {
            types: &types,
            items: &items,
            used: items.fns.union(&items.tables).cloned().collect(),
            renamed: BTreeMap::new(),
            vars: Env::new(),
            counter: 0,
        };
        for p in params {
            names.used.insert(p.name.clone());
            names.vars.insert(p.name.clone(), Some(p.ty.clone()));
        }
        names.block(body);
    };
    for item in &mut m.items {
        match item {
            Item::Fn(f) => rename(&mut f.body, &f.params),
            Item::Test(t) => rename(&mut t.body, &[]),
            Item::Impl(im) => {
                for f in &mut im.methods {
                    rename(&mut f.body, &f.params);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Items {
    fns: BTreeSet<String>,
    tables: BTreeSet<String>,
    static_methods: BTreeSet<(String, String)>,
}

struct Names<'m> {
    types: &'m DeclaredTypes,
    items: &'m Items,
    /// All names that the function has used so far.
    used: BTreeSet<String>,
    /// What the names in scope are called now.
    renamed: BTreeMap<String, String>,
    /// The types of the variables in scope, by their new names.
    vars: Env,
    counter: usize,
}

impl Names<'_> {
    /// Declares a variable from here to the end of the scope.
    fn declare(&mut self, name: &mut String, ty: Option<TypeExpr>) {
        if self.used.insert(name.clone()) {
            self.renamed.remove(name);
        } else {
            let unique = loop {
                self.counter += 1;
                let unique = format!("$local_{name}_{}", self.counter);
                if self.used.insert(unique.clone()) {
                    break unique;
                }
            };
            self.renamed.insert(name.clone(), unique.clone());
            *name = unique;
        }
        self.vars.insert(name.clone(), ty);
    }

    /// Runs `inner` in a scope of its own.
    fn scope(&mut self, inner: impl FnOnce(&mut Self)) {
        let around = self.renamed.clone();
        inner(self);
        self.renamed = around;
    }

    fn use_of(&self, name: &mut String) {
        if let Some(unique) = self.renamed.get(name) {
            *name = unique.clone();
        }
    }

    fn ty_of(&self, e: &Expr) -> Option<TypeExpr> {
        self.types.expr_ty(e, &lookup(&self.vars))
    }

    fn block(&mut self, b: &mut Block) {
        self.scope(|names| names.open_block(b));
    }

    fn open_block(&mut self, b: &mut Block) {
        for stmt in &mut b.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail);
        }
    }

    fn range_body(&mut self, var: &mut String, ty: TypeExpr, body: &mut Block) {
        self.scope(|names| {
            names.declare(var, Some(ty));
            names.open_block(body);
        });
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.expr(value);
                let ty = ty.clone().or_else(|| self.ty_of(value));
                self.declare(name, ty);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(name, _) | LValue::Field { base: name, .. } => self.use_of(name),
                    LValue::Index { base, index, .. } => {
                        self.use_of(base);
                        self.expr(index);
                    }
                    LValue::TableField { key, .. } => self.expr(key),
                }
                self.expr(value);
            }
            Stmt::Return { value: Some(e), .. }
            | Stmt::Fail {
                message: Some(e), ..
            }
            | Stmt::ExprStmt { expr: e, .. } => self.expr(e),
            Stmt::Return { value: None, .. }
            | Stmt::Fail { message: None, .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                if let Some(b) = else_blk {
                    self.block(b);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond);
                for clause in invariants.iter_mut().chain(decreases) {
                    self.expr(clause);
                }
                self.block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                let ty = self.types.range_ty(start, end, &lookup(&self.vars));
                self.range_body(var, ty, body);
            }
            Stmt::ParFor {
                var,
                start,
                end,
                body,
                reduce,
                ..
            } => {
                self.expr(start);
                self.expr(end);
                if let Some((sum, _)) = reduce {
                    self.use_of(sum);
                }
                let ty = self.types.range_ty(start, end, &lookup(&self.vars));
                self.range_body(var, ty, body);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter);
                self.scope(|names| {
                    names.declare(var, None);
                    names.open_block(body);
                });
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Var(name, _) => self.use_of(name),
            Expr::Call { callee, args, .. } => {
                let mut unique = callee.clone();
                self.use_of(&mut unique);
                let var = lookup(&self.vars)(&unique);
                if !self.items.fns.contains(callee) || (unique != *callee && hides_fn(&var)) {
                    *callee = unique;
                }
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let method = (receiver.clone(), method.clone());
                if !self.items.static_methods.contains(&method) {
                    self.use_of(receiver);
                }
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            Expr::TableIndex { table, key, .. } => {
                if !self.items.tables.contains(table) {
                    self.use_of(table);
                }
                self.expr(key);
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver);
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, value) in fields {
                    self.expr(value);
                }
            }
            Expr::VecLit { elems, .. } => {
                for elem in elems {
                    self.expr(elem);
                }
            }
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.expr(e);
                    }
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    let bound: BTreeMap<String, Option<TypeExpr>> = {
                        let vars = lookup(&self.vars);
                        let bound = self.types.pattern_vars(&arm.pattern, scrutinee, &vars);
                        (bound.into_iter())
                            .map(|(name, ty)| (name.to_string(), ty))
                            .collect()
                    };
                    self.scope(|names| {
                        // The alternatives of an `|` pattern bind the same variables.
                        for (name, ty) in bound {
                            names.declare(&mut name.clone(), ty);
                        }
                        names.pattern(&mut arm.pattern);
                        for e in arm.guard.iter_mut().chain([&mut arm.body]) {
                            names.expr(e);
                        }
                    });
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.expr(body);
                for arm in arms {
                    let op = self.types.effect_op(effect, &arm.op_name);
                    let tys: Vec<_> = (op.into_iter())
                        .flat_map(|op| op.params.iter().map(|p| p.ty.clone()))
                        .collect();
                    self.scope(|names| {
                        for (nth, param) in arm.params.iter_mut().enumerate() {
                            names.declare(param, tys.get(nth).cloned());
                        }
                        names.expr(&mut arm.body);
                    });
                }
            }
            Expr::Closure { params, body, .. } => self.scope(|names| {
                for param in params {
                    names.declare(param, None);
                }
                names.expr(body);
            }),
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => {}
        }
    }

    /// Renames what `pattern` binds. The variables are declared.
    fn pattern(&self, pattern: &mut Pattern) {
        match pattern {
            Pattern::Bind(name)
            | Pattern::Variant {
                bind: Some(name), ..
            } => self.use_of(name),
            Pattern::Tuple(parts) | Pattern::Or(parts) => {
                for part in parts {
                    self.pattern(part);
                }
            }
            Pattern::Variant { bind: None, .. }
            | Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }
}
