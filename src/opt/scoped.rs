//! A walk over the expressions of a function that knows the variables in scope and their types.

use crate::ast::*;
use crate::opt::generic_fns::{lookup, Env};
use crate::verify::expr_ty::{vec_elem_ty, DeclaredTypes};

/// A pass overrides `expr`, `stmt` or `bind`, and calls the `walk_` function to visit the parts.
pub(crate) trait ScopedWalk {
    fn types(&self) -> &DeclaredTypes;

    fn expr(&mut self, e: &mut Expr, env: &Env) {
        self.walk_expr(e, env);
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        self.walk_stmt(stmt, env);
    }

    /// Adds a variable to the scope. `None` is an unknown type.
    fn bind(&mut self, env: &mut Env, name: &str, ty: Option<TypeExpr>) {
        env.insert(name.to_string(), ty);
    }

    fn function(&mut self, f: &mut FnDef) {
        let mut env = Env::new();
        for p in &f.params {
            self.bind(&mut env, &p.name, Some(p.ty.clone()));
        }
        self.exprs(f.requires.iter_mut().chain(&mut f.decreases), &env);
        self.block(&mut f.body, &env);
        if let Some(result) = &f.ensures_bind {
            self.bind(&mut env, result, Some(f.ret_ty.clone()));
        }
        self.exprs(&mut f.ensures, &env);
    }

    fn block(&mut self, blk: &mut Block, outer: &Env) {
        let mut env = outer.clone();
        for stmt in &mut blk.stmts {
            self.stmt(stmt, &mut env);
        }
        self.exprs(blk.tail.as_deref_mut(), &env);
    }

    fn walk_stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                self.expr(value, env);
                let ty = ty.clone().or_else(|| {
                    let first = self.types().expr_ty(value, &lookup(env))?;
                    Some(self.types().let_ty(*mutable, first))
                });
                self.bind(env, name, ty);
            }
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key: at, .. } | LValue::Index { index: at, .. } = target
                {
                    self.expr(at, env);
                }
                self.expr(value, env);
            }
            Stmt::Return { value: e, .. } | Stmt::Fail { message: e, .. } => self.exprs(e, env),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, env);
                self.block(then_blk, env);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk, env);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond, env);
                self.exprs(invariants.iter_mut().chain(decreases), env);
                self.block(body, env);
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
                self.expr(start, env);
                self.expr(end, env);
                let ty = self.types().range_ty(start, end, &lookup(env));
                let mut env = env.clone();
                self.bind(&mut env, var, Some(ty));
                self.block(body, &env);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                self.expr(iter, env);
                let elem = match self.types().expr_ty(iter, &lookup(env)) {
                    Some(TypeExpr::Named(container)) => vec_elem_ty(&container),
                    _ => None,
                };
                let mut env = env.clone();
                self.bind(&mut env, var, elem);
                self.block(body, &env);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body, env);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.expr(expr, env),
        }
    }

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e mut Expr>, env: &Env) {
        for e in exprs {
            self.expr(e, env);
        }
    }

    fn walk_expr(&mut self, expr: &mut Expr, env: &Env) {
        match expr {
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs, env);
                self.expr(rhs, env);
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                self.exprs(args.iter_mut().map(|a| &mut a.expr), env);
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver, env);
                self.exprs(args.iter_mut().map(|a| &mut a.expr), env);
            }
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::TableIndex { key: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Comptime { expr: inner, .. }
            | Expr::Try { expr: inner, .. }
            | Expr::Old(inner, _) => self.expr(inner, env),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                self.exprs(fields.iter_mut().map(|(_, value)| value), env);
            }
            Expr::VecLit { elems, .. } => self.exprs(elems, env),
            Expr::FormatStr { parts, .. } => {
                let exprs = parts.iter_mut().filter_map(|part| match part {
                    FormatPart::Expr(e) => Some(e),
                    FormatPart::Lit(_) => None,
                });
                self.exprs(exprs, env);
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, env);
                self.block(then_blk, env);
                self.block(else_blk, env);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, env);
                for arm in arms {
                    let bound = self
                        .types()
                        .pattern_vars(&arm.pattern, scrutinee, &lookup(env));
                    let mut arm_env = env.clone();
                    for (name, ty) in bound {
                        self.bind(&mut arm_env, name, ty);
                    }
                    self.exprs(&mut arm.guard, &arm_env);
                    self.expr(&mut arm.body, &arm_env);
                }
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.expr(body, env);
                for arm in arms {
                    let op = self.types().effect_op(effect, &arm.op_name);
                    let tys = op.into_iter().flat_map(|op| &op.params);
                    let tys: Vec<_> = tys.map(|p| p.ty.clone()).collect();
                    let mut arm_env = env.clone();
                    for (name, ty) in arm.params.iter().zip(tys) {
                        self.bind(&mut arm_env, name, Some(ty));
                    }
                    self.expr(&mut arm.body, &arm_env);
                }
            }
            Expr::Closure { params, body, .. } => {
                let mut body_env = env.clone();
                for name in params {
                    self.bind(&mut body_env, name, None);
                }
                self.expr(body, &body_env);
            }
            Expr::TierRpc { body, .. } => self.block(body, env),
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => {}
        }
    }
}
