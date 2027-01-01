//! IEEE binary64 for pure scalar queries. Keep unsupported float operations
//! opaque throughout a function, including when a caller inlines its body.

use super::*;

pub(super) const SORT: &str = "(_ FloatingPoint 11 53)";

struct Fragment {
    has_float: bool,
}

fn scalar(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::F64 | TypeExpr::Bool)
}

pub(super) fn supports(f: &FnDef) -> bool {
    if f.fast_math
        || !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.decreases.is_some()
        || !scalar(&f.ret_ty)
        || !f
            .params
            .iter()
            .all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
    {
        return false;
    }
    let mut fragment = Fragment {
        has_float: f.ret_ty == TypeExpr::F64 || f.params.iter().any(|p| p.ty == TypeExpr::F64),
    };
    fragment.block(&f.body)
        && f.requires
            .iter()
            .chain(&f.ensures)
            .all(|e| fragment.expr(e))
        && fragment.has_float
}

impl Fragment {
    fn block(&mut self, b: &Block) -> bool {
        b.stmts.iter().all(|stmt| match stmt {
            Stmt::Let { ty, value, .. } => ty.as_ref().is_none_or(scalar) && self.expr(value),
            Stmt::Return { value: Some(e), .. } => self.expr(e),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond)
                    && self.block(then_blk)
                    && else_blk.as_ref().is_none_or(|b| self.block(b))
            }
            _ => false,
        }) && b.tail.as_deref().is_none_or(|e| self.expr(e))
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match e {
            Expr::FloatLit(..) => {
                self.has_float = true;
                true
            }
            Expr::Var(..) | Expr::BoolLit(..) => true,
            Expr::Unary { expr, .. } => self.expr(expr),
            Expr::Binary { op, lhs, rhs, .. } => {
                let followed = matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::And
                        | BinOp::Or
                );
                followed && self.expr(lhs) && self.expr(rhs)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => self.expr(cond) && self.block(then_blk) && self.block(else_blk),
            _ => false,
        }
    }
}

pub(super) fn from_bits(bits: &str) -> SymVal {
    SymVal::Float(format!("((_ to_fp 11 53) {bits})"))
}

pub(super) fn binary(op: BinOp, a: &str, b: &str) -> Option<SymVal> {
    use BinOp::*;
    let pred = match op {
        Add | Sub | Mul | Div => {
            let name = match op {
                Add => "fp.add",
                Sub => "fp.sub",
                Mul => "fp.mul",
                _ => "fp.div",
            };
            return Some(SymVal::Float(format!("({name} RNE {a} {b})")));
        }
        // SMT equality distinguishes the two zeros and equates NaN to itself.
        // fp.eq, like the execution engines, does the opposite.
        Eq => "fp.eq",
        Ne => return Some(SymVal::Bool(format!("(not (fp.eq {a} {b}))"))),
        Lt => "fp.lt",
        Le => "fp.leq",
        Gt => "fp.gt",
        Ge => "fp.geq",
        _ => return None,
    };
    Some(SymVal::Bool(format!("({pred} {a} {b})")))
}
