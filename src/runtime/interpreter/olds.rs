use crate::ast::*;

/// The expressions in the `old(..)` of `f`.
pub(super) fn of_fn(f: &FnDef) -> Vec<Expr> {
    let mut olds = Olds(Vec::new());
    olds.exprs(f.requires.iter().chain(&f.ensures).chain(&f.decreases));
    olds.block(&f.body);
    olds.0
}

struct Olds(Vec<Expr>);

impl Olds {
    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        exprs.into_iter().for_each(|e| self.expr(e));
    }

    fn block(&mut self, block: &Block) {
        block.stmts.iter().for_each(|s| self.stmt(s));
        self.exprs(block.tail.as_deref());
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { value, .. } => self.expr(value),
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(..) | LValue::Field { .. } => {}
                    LValue::TableField { key: at, .. } | LValue::Index { index: at, .. } => {
                        self.expr(at)
                    }
                }
                self.expr(value);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => self.exprs(value),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                else_blk.iter().for_each(|b| self.block(b));
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond);
                self.exprs(invariants.iter().chain(decreases));
                self.block(body);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                self.exprs([start, end]);
                self.block(body);
            }
            Stmt::ForIn { iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body)
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.expr(expr),
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Old(inner, _) => self.0.push((**inner).clone()),
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Hole { .. } => {}
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::TableIndex { key: expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Closure { body: expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr),
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                self.exprs(fields.iter().map(|(_, value)| value))
            }
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                self.exprs(args.iter().map(|arg| &arg.expr))
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver);
                self.exprs(args.iter().map(|arg| &arg.expr));
            }
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.exprs(&arm.guard);
                    self.expr(&arm.body);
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
            Expr::Handle { body, arms, .. } => {
                self.expr(body);
                self.exprs(arms.iter().map(|arm| &arm.body));
            }
            Expr::FormatStr { parts, .. } => self.exprs(parts.iter().filter_map(|p| match p {
                FormatPart::Lit(_) => None,
                FormatPart::Expr(e) => Some(e),
            })),
            Expr::VecLit { elems, .. } => self.exprs(elems),
        }
    }
}
