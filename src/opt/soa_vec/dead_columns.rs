//! Drops the columns that a function fills but never reads.

use super::walk::{expr_parts, stmt_parts, Part};
use super::*;

/// The start of the name of a variable that holds an element only because reading it checks the
/// index. Any column of the vector can do that.
pub(super) const INDEX_CHECK: &str = "__ax_soa_check_";

/// The columns of one vector that this function makes: each name, and whether it holds floats.
pub(super) type MadeHere = Vec<(String, bool)>;

pub(super) fn remove(body: &mut Block, vectors: &[MadeHere], next: &mut usize) {
    let mut uses = Uses {
        tracked: vectors.iter().flatten().map(|(name, _)| name).collect(),
        read: BTreeSet::new(),
    };
    uses.block(body);
    let read = uses.read;

    let mut removal = Removal {
        dead: BTreeMap::new(),
        next,
    };
    for columns in vectors {
        // One column stays, for the length and for the checks of an index.
        let kept = columns.iter().find(|(name, _)| read.contains(name));
        let (kept, _) = kept.unwrap_or(&columns[0]);
        for (name, float) in columns {
            if name != kept && !read.contains(name) {
                removal.dead.insert(name.clone(), (kept.clone(), *float));
            }
        }
    }
    if !removal.dead.is_empty() {
        removal.block(body);
    }
}

fn only_fills(method: &str) -> bool {
    matches!(method, "push" | "set" | "reserve")
}

/// Finds the columns with a use other than filling them or asking for the length.
struct Uses<'a> {
    tracked: BTreeSet<&'a String>,
    read: BTreeSet<String>,
}

impl Uses<'_> {
    fn name(&mut self, name: &String) {
        if self.tracked.contains(name) {
            self.read.insert(name.clone());
        }
    }

    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        }
    }

    fn block(&mut self, block: &mut Block) {
        for stmt in &mut block.stmts {
            match stmt {
                Stmt::Let { name, value, .. }
                    if self.tracked.contains(name) || name.starts_with(INDEX_CHECK) =>
                {
                    expr_parts(value, &mut |part| self.part(part));
                }
                Stmt::ExprStmt { expr, .. } => match expr {
                    Expr::MethodCall {
                        receiver, method, ..
                    } if only_fills(method) && self.tracked.contains(receiver) => {
                        expr_parts(expr, &mut |part| self.part(part));
                    }
                    _ => self.expr(expr),
                },
                Stmt::Assign { target, .. } => {
                    match target {
                        LValue::Var(name, _)
                        | LValue::Field { base: name, .. }
                        | LValue::TableField { table: name, .. }
                        | LValue::Index { base: name, .. } => self.name(name),
                    }
                    stmt_parts(stmt, &mut |part| self.part(part));
                }
                _ => stmt_parts(stmt, &mut |part| self.part(part)),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Var(name, _) | Expr::TableIndex { table: name, .. } => self.name(name),
            Expr::MethodCall {
                receiver, method, ..
            } if method != "len" => self.name(receiver),
            _ => {}
        }
        expr_parts(expr, &mut |part| self.part(part));
    }
}

struct Removal<'n> {
    /// For each dead column, the column that stays, and whether the dead one holds floats.
    dead: BTreeMap<String, (String, bool)>,
    next: &'n mut usize,
}

impl Removal<'_> {
    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        }
    }

    fn block(&mut self, block: &mut Block) {
        let stmts = std::mem::take(&mut block.stmts);
        for mut stmt in stmts {
            stmt_parts(&mut stmt, &mut |part| self.part(part));
            match stmt {
                Stmt::Let { ref name, .. } if self.dead.contains_key(name) => {}
                Stmt::ExprStmt {
                    expr:
                        Expr::MethodCall {
                            receiver,
                            method,
                            args,
                            ..
                        },
                    ..
                } if only_fills(&method) && self.dead.contains_key(&receiver) => {
                    let float = self.dead[&receiver].1;
                    for arg in args {
                        if !cannot_fault(&arg.expr, float) {
                            *self.next += 1;
                            let name = format!("__ax_soa_fault_{}", self.next);
                            block.stmts.push(bind(&name, None, arg.expr, arg.span));
                        }
                    }
                }
                stmt => block.stmts.push(stmt),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        if let Expr::MethodCall {
            receiver, method, ..
        } = expr
        {
            if !only_fills(method) {
                if let Some((kept, _)) = self.dead.get(receiver) {
                    *receiver = kept.clone();
                }
            }
        }
        expr_parts(expr, &mut |part| self.part(part));
    }
}

/// Whether `e` gives a value for all values of its variables, and does nothing else. `float` says
/// that `e` is known to be a float.
fn cannot_fault(e: &Expr, float: bool) -> bool {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::Var(..) => true,
        Expr::FieldAccess { expr, .. } => cannot_fault(expr, false),
        Expr::Unary { op, expr, .. } => {
            (float || *op == UnaryOp::Not || matches!(**expr, Expr::IntLit(..)))
                && cannot_fault(expr, float)
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let total = match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                    float || is_float(lhs) || is_float(rhs)
                }
                BinOp::Mod | BinOp::Shl | BinOp::Shr => false,
                BinOp::WrapAdd
                | BinOp::WrapSub
                | BinOp::WrapMul
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => true,
            };
            // A float operator can have an integer as one side: `1.5 + (10 / z)`.
            total && [lhs, rhs].iter().all(|e| cannot_fault(e, is_float(e)))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let total = |b: &Block| {
                b.stmts.is_empty() && b.tail.as_deref().is_none_or(|e| cannot_fault(e, float))
            };
            cannot_fault(cond, false) && total(then_blk) && total(else_blk)
        }
        _ => false,
    }
}

/// Whether the form of `e` alone shows that it is a float.
fn is_float(e: &Expr) -> bool {
    match e {
        Expr::FloatLit(..) => true,
        Expr::Unary { expr, .. } => is_float(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                && (is_float(lhs) || is_float(rhs))
        }
        _ => false,
    }
}
