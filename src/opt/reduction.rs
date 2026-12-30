//! The terms of `par_for .. reduce(op: t)`. A body adds to `t` and does not read it: a chunk knows
//! only its own part of the total. Each term gets a name before any pass moves operands, so `t` is
//! never an operand that a pass reads early.

use super::concurrent::collect_free_vars_expr;
use super::shorthand::{each_part, each_stmt_part, Part};
use crate::ast::*;
use std::collections::BTreeSet;

/// Makes `let a = x; let b = y; t = t + a; t = t + b;` of `t = t + x + y`, and the same of `t += x`.
/// The lowering refuses every other statement with `t`.
pub(crate) fn name_terms(m: &mut Module) {
    let mut pass = Terms::default();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => pass.block(&mut f.body),
            Item::Impl(im) => im.methods.iter_mut().for_each(|f| pass.block(&mut f.body)),
            Item::Test(t) => pass.block(&mut t.body),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Terms {
    /// The reductions around a statement.
    active: Vec<(String, BinOp)>,
    named: usize,
}

impl Terms {
    fn block(&mut self, block: &mut Block) {
        for mut stmt in std::mem::take(&mut block.stmts) {
            let outside = self.active.len();
            if let Stmt::ParFor { reduce, .. } = &stmt {
                self.active.extend(reduce.clone());
            }
            each_stmt_part(&mut stmt, &mut |part| self.part(part));
            self.active.truncate(outside);
            match self.named_terms(&stmt) {
                Some(stmts) => block.stmts.extend(stmts),
                None => block.stmts.push(stmt),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.part(Part::Expr(tail));
        }
    }

    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => each_part(e, &mut |part| self.part(part)),
            Part::Block(b) => self.block(b),
        }
    }

    fn named_terms(&mut self, stmt: &Stmt) -> Option<Vec<Stmt>> {
        let Stmt::Assign {
            target: LValue::Var(total, _),
            op: assign,
            value,
            span,
        } = stmt
        else {
            return None;
        };
        let (_, op) = *self.active.iter().rev().find(|(name, _)| name == total)?;
        let mut terms = Vec::new();
        match (assign, op) {
            (AssignOp::AddAssign, BinOp::Add) => terms.push(value),
            (AssignOp::Assign, _) => split(value, total, op, &mut terms)?,
            _ => return None,
        }
        let (mut lets, mut adds) = (Vec::new(), Vec::new());
        for term in terms {
            self.named += 1;
            let name = format!("term${}", self.named);
            let var = |name: &str| Box::new(Expr::Var(name.to_string(), *span));
            adds.push(Stmt::Assign {
                target: LValue::Var(total.clone(), *span),
                op: AssignOp::Assign,
                value: Expr::Binary {
                    op,
                    lhs: var(total),
                    rhs: var(&name),
                    span: *span,
                },
                span: *span,
            });
            lets.push(Stmt::Let {
                mutable: false,
                name,
                ty: None,
                value: term.clone(),
                span: *span,
            });
        }
        lets.extend(adds);
        Some(lets)
    }
}

/// Collects the operands of `value` except `total`, in the order of the text.
fn split<'e>(value: &'e Expr, total: &str, op: BinOp, terms: &mut Vec<&'e Expr>) -> Option<()> {
    match value {
        Expr::Var(name, _) if name == total => Some(()),
        Expr::Binary {
            op: found,
            lhs,
            rhs,
            ..
        } if *found == op => {
            if mentions(lhs, total) {
                split(lhs, total, op, terms)?;
                terms.push(rhs);
            } else {
                terms.push(lhs);
                split(rhs, total, op, terms)?;
            }
            Some(())
        }
        _ => None,
    }
}

fn mentions(e: &Expr, name: &str) -> bool {
    let mut uses = BTreeSet::new();
    collect_free_vars_expr(e, &BTreeSet::new(), &mut uses);
    uses.contains(name)
}
