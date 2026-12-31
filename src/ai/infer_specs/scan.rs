//! Lift a pointwise postcondition to the prefix visited by a vector scan.
//! An observer is an existing input, never a new parameter or assumption.
use super::*;

fn len_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if method == "len" && args.is_empty() => Some(receiver),
        _ => None,
    }
}

fn is_vector(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if name == "Vec" || name == "Vec<u64>")
}

fn observer<'a>(expr: &'a Expr, f: &FnDef, input: &str, result: &str) -> Option<&'a str> {
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            observer(lhs, f, input, result).or_else(|| observer(rhs, f, input, result))
        }
        Expr::Unary { expr, .. } => observer(expr, f, input, result),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } if method == "get" && (receiver == input || receiver == result) => {
            let [arg] = args.as_slice() else { return None };
            let Expr::Var(name, _) = &arg.expr else {
                return None;
            };
            f.params
                .iter()
                .any(|p| p.name == *name && p.mode == ParamMode::Read && p.ty == TypeExpr::U64)
                .then_some(name)
        }
        _ => None,
    }
}

pub(super) fn candidates(f: &FnDef, index: usize) -> Vec<String> {
    let Some(Stmt::While {
        cond:
            Expr::Binary {
                op: BinOp::Lt,
                lhs,
                rhs,
                ..
            },
        body,
        ..
    }) = f.body.stmts.get(index)
    else {
        return vec![];
    };
    let (Expr::Var(counter, _), Some(input), Some(result)) = (&**lhs, len_of(rhs), &f.ensures_bind)
    else {
        return vec![];
    };
    let Some(Expr::Var(acc, span)) = f.body.tail.as_deref() else {
        return vec![];
    };
    if !f
        .params
        .iter()
        .any(|p| p.name == input && p.mode == ParamMode::Read && is_vector(&p.ty))
        || !body
            .stmts
            .iter()
            .any(|s| affine::update(s) == Some((counter, 1)))
    {
        return vec![];
    }
    let replace = BTreeMap::from([(result.clone(), Expr::Var(acc.clone(), *span))]);
    let mut facts = Vec::new();
    for post in &f.ensures {
        let Some(k) = observer(post, f, input, result) else {
            continue;
        };
        let relation = fmt::format_expr(&subst_expr_vars(post, &replace));
        // Early exit at i leaves only the strictly earlier elements scanned.
        // The postcondition itself carries that guard for an index result.
        let text = if counter == acc {
            relation
        } else {
            format!("{k} >= {counter} || ({relation})")
        };
        facts.push(text);
        if facts.len() == MAX_LOOP_RELATIONS {
            break;
        }
    }
    if facts.is_empty() {
        return facts;
    }
    // An index witness must already lie in the visited prefix. A scan of
    // adjacent pairs also needs the lower bound before reading i - 1.
    for post in &f.ensures {
        let Expr::Binary { op, lhs, rhs, .. } = post else {
            continue;
        };
        if !matches!(&**lhs, Expr::Var(name,_) if name==result) {
            continue;
        }
        match op {
            BinOp::Lt if counter != acc && len_of(rhs) == Some(input) => {
                facts.insert(0, format!("{acc} < {counter}"));
                break;
            }
            BinOp::Gt if counter == acc && matches!(&**rhs, Expr::IntLit(0, _)) => {
                facts.insert(0, format!("{counter} > 0"));
                break;
            }
            _ => {}
        }
    }
    if is_vector(&f.ret_ty) {
        facts.insert(0, format!("{acc}.len() == {counter}"));
    }
    facts
}
