use super::smt::Formula;
use axiom::ast::{BinOp, Expr, FnDef, ParamMode, Stmt, Tier, TypeExpr};
use std::collections::BTreeMap;

pub fn encode(f: &FnDef) -> Result<String, String> {
    if f.tier != Tier::Shared
        || f.reactive
        || f.memo
        || f.fast_math
        || f.is_priv
        || !f.type_params.is_empty()
        || !f.type_bounds.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || !f.requires.is_empty()
        || !f.ensures.is_empty()
        || f.decreases.is_some()
        || f.ret_ty != TypeExpr::U64
        || !(1..=8).contains(&f.params.len())
        || f.params
            .iter()
            .any(|p| p.ty != TypeExpr::U64 || p.mode != ParamMode::Read)
    {
        return Err("unsupported function signature, contract or modifier".into());
    }
    let mut env = BTreeMap::new();
    for (i, p) in f.params.iter().enumerate() {
        env.insert(p.name.as_str(), format!("x{i}"));
    }
    let mut smt = Formula::new("src");
    for stmt in &f.body.stmts {
        let Stmt::Let {
            mutable: false,
            name,
            ty: Some(TypeExpr::U64),
            value,
            ..
        } = stmt
        else {
            return Err("expected immutable u64 binding".into());
        };
        let rhs = expr(value, &env, &mut smt)?;
        if env.insert(name, rhs).is_some() {
            return Err("shadowed binding".into());
        }
    }
    let tail = f.body.tail.as_deref().ok_or("missing tail expression")?;
    let result = expr(tail, &env, &mut smt)?;
    Ok(smt.finish(&result))
}

fn expr(e: &Expr, env: &BTreeMap<&str, String>, smt: &mut Formula) -> Result<String, String> {
    match e {
        Expr::Var(name, _) => env
            .get(name.as_str())
            .cloned()
            .ok_or("unknown binding".into()),
        Expr::IntLit(n, _) => {
            let n = u64::try_from(*n).map_err(|_| "expected u64 literal")?;
            Ok(format!("(_ bv{n} 64)"))
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = expr(lhs, env, smt)?;
            let mut b = expr(rhs, env, smt)?;
            let op = match op {
                BinOp::WrapAdd => "bvadd",
                BinOp::WrapSub => "bvsub",
                BinOp::WrapMul => "bvmul",
                BinOp::BitAnd => "bvand",
                BinOp::BitOr => "bvor",
                BinOp::BitXor => "bvxor",
                BinOp::Div | BinOp::Mod => {
                    smt.trap_if_zero(&b);
                    if *op == BinOp::Div {
                        "bvudiv"
                    } else {
                        "bvurem"
                    }
                }
                BinOp::Shl | BinOp::Shr => {
                    b = format!("((_ zero_extend 58) ((_ extract 5 0) {b}))");
                    if *op == BinOp::Shl {
                        "bvshl"
                    } else {
                        "bvlshr"
                    }
                }
                _ => return Err(format!("unsupported source operator {op:?}")),
            };
            Ok(smt.value(format!("({op} {a} {b})")))
        }
        _ => Err("unsupported source expression".into()),
    }
}
