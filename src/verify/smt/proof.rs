//! Explicit proof requests. Keep relational queries and portable verification
//! conditions out of the ordinary compiler and its proof cache.
use super::*;

pub(crate) struct Query {
    pub clause: String,
    pub problem: String,
}

fn scalar(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool)
}

// Restrict the pilot to first-order, loop-free programs. No calls with
// unverified contracts, hidden state, nondeterminism or I/O.
fn expression(e: &Expr) -> bool {
    match e {
        Expr::Var(..) | Expr::IntLit(..) | Expr::BoolLit(..) => true,
        Expr::Declassify { expr, .. } | Expr::Unary { expr, .. } => expression(expr),
        Expr::Binary { lhs, rhs, .. } => expression(lhs) && expression(rhs),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => expression(cond) && block(then_blk) && block(else_blk),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            let [first, second] = arms.as_slice() else {
                return false;
            };
            // Keep the original match for the SMT evaluator, which evaluates
            // the scrutinee once and checks faults under each arm's path.
            matches!((&first.pattern, &second.pattern), (Pattern::Bool(a), Pattern::Bool(b)) if a != b)
                && expression(scrutinee)
                && arms
                    .iter()
                    .all(|arm| arm.guard.is_none() && expression(&arm.body))
        }
        _ => false,
    }
}

fn block(b: &Block) -> bool {
    b.stmts.iter().all(|stmt| match stmt {
        Stmt::Let { ty, value, .. } => ty.as_ref().is_none_or(scalar) && expression(value),
        Stmt::Return {
            value: Some(value), ..
        } => expression(value),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => expression(cond) && block(then_blk) && else_blk.as_ref().is_none_or(block),
        _ => false,
    }) && b.tail.as_deref().is_none_or(expression)
}

/// Compare implementations. Neither run may assume the function's own
/// ensures. Share public inputs, duplicate each secret independently.
fn product(f: &FnDef) -> Result<(FnDef, FnDef), String> {
    if !f.requires.is_empty() {
        return Err("noninterference currently requires an unrestricted input domain".into());
    }
    let mut body = f.clone();
    body.name = "$implementation".into();
    body.ensures.clear();
    body.ensures_bind = None;
    let mut probe = body.clone();
    probe.name = "$public_result".into();
    let span = f.span;
    let mut args = Vec::new();
    let mut other = Vec::new();
    for p in &f.params {
        let mut second = p.clone();
        if matches!(p.ty, TypeExpr::Secret(..)) {
            second.name = format!("$other_{}", p.name);
            probe.params.push(second.clone());
        }
        args.push(CallArg::read(Expr::Var(p.name.clone(), span)));
        other.push(CallArg::read(Expr::Var(second.name, span)));
    }
    if probe.params.len() == f.params.len() {
        return Err("noninterference needs at least one Secret parameter".into());
    }
    let call = |args| {
        Box::new(Expr::Call {
            callee: body.name.clone(),
            args,
            span,
        })
    };
    probe.ret_ty = TypeExpr::Bool;
    probe.body.stmts.clear();
    probe.body.tail = Some(Box::new(Expr::Binary {
        op: BinOp::Eq,
        lhs: call(args),
        rhs: call(other),
        span,
    }));
    probe.ensures_bind = Some("$same".into());
    probe.ensures = vec![Expr::Var("$same".into(), span)];
    Ok((body, probe))
}

pub(crate) fn run(
    m: &Module,
    name: &str,
    noninterference: bool,
    export: bool,
) -> Result<(FnVerification, Vec<Query>), String> {
    let f = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        })
        .ok_or_else(|| format!("unknown function '{name}'"))?;
    if !noninterference && f.ensures.is_empty() {
        return Err("expected a postcondition or --noninterference".into());
    }
    if fp::supports(f) {
        if export || noninterference {
            return Err("f64 proofs do not support --alethe or --noninterference".into());
        }
    } else if !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.decreases.is_some()
        || !scalar(&f.ret_ty)
        || !f.params.iter().all(|p| {
            p.mode == ParamMode::Read
                && (scalar(&p.ty) || matches!(&p.ty, TypeExpr::Secret(_, inner) if scalar(inner)))
        })
        || !block(&f.body)
        || !f.requires.iter().chain(&f.ensures).all(expression)
    {
        return Err(
            "unsupported proof target: expected a pure, loop-free scalar function without calls"
                .into(),
        );
    }
    // Do not import assumptions or state from other functions.
    let mut isolated = Module {
        name: m.name.clone(),
        imports: vec![],
        items: vec![],
        public_symbols: BTreeSet::new(),
        private_symbols: BTreeSet::new(),
        pure_modules: m.pure_modules.clone(),
        visibility_violations: vec![],
    };
    let target = if noninterference {
        let (body, probe) = product(f)?;
        isolated.items.push(Item::Fn(body));
        probe
    } else {
        f.clone()
    };
    let defs = Definitions::new(&isolated);
    let mut queries = Vec::new();
    let result = verify_fn(&target, &defs, export.then_some(&mut queries));
    Ok((result, queries))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PURE_CORE: &str = include_str!("../../../examples/pure_core.ax");

    fn export(source: &str, name: &str) -> (FnVerification, Vec<Query>) {
        let module = crate::parser::parse_module(source).unwrap();
        let (result, queries) = run(&module, name, false, true).unwrap();
        assert_eq!(queries.len(), result.obligations_checked);
        (result, queries)
    }

    // Solve each standalone Alethe input, independently of the verifier's batch.
    fn check_query(query: &Query, expected: &str) {
        let problem = &query.problem;
        assert!(problem.starts_with("(set-logic QF_LIA)\n"));
        assert!(problem.contains("(assert (not "));
        assert!(problem.ends_with("(check-sat)\n"));
        let reply = z3_pool::query_z3(problem, None).unwrap();
        assert_eq!(reply.status, expected, "{}\n{problem}", query.clause);
    }

    #[test]
    fn wrapping_zero_needs_an_explicit_domain_for_the_operand() {
        for op in ["+%", "-%"] {
            let bounded =
                format!("module m fn f(x: u64) -> u64 ensures |r| {{ r == x }} {{ x {op} 0 }}");
            let (result, direct) = export(&bounded, "f");
            assert_eq!(result.status, VerifyStatus::Proven);
            assert!(!direct[0].problem.contains("(mod "));

            let wide = format!(
                "module m fn f(x: u64) -> u64 ensures |r| {{ ((x + 1) {op} 0) == x + 1 }} {{ x }}"
            );
            let (result, wrapped) = export(&wide, "f");
            assert_eq!(result.status, VerifyStatus::ProofFailed);
            let claim = wrapped.last().unwrap();
            assert!(claim.problem.contains("(mod "));
            check_query(claim, "sat");
        }
    }

    #[test]
    fn bool_match_exports_remaining_coverage_safety_and_both_postconditions() {
        let (result, queries) = export(PURE_CORE, "remaining");
        assert_eq!(result.status, VerifyStatus::Proven, "{result:?}");
        // The subtraction runs in the body and in `ensures[1]`.
        assert_eq!(queries.len(), 5);
        for prefix in [
            "match covers every value",
            "arithmetic safety",
            "ensures[0]",
            "ensures[1]",
        ] {
            let query = queries
                .iter()
                .find(|q| q.clause.starts_with(prefix))
                .unwrap();
            check_query(query, "unsat");
        }
    }

    #[test]
    fn bool_match_wrong_false_arm_has_a_counterexample_in_the_export() {
        let wrong = PURE_CORE.replace("false => available,", "false => 0,");
        let (result, queries) = export(&wrong, "remaining");
        assert_eq!(result.status, VerifyStatus::ProofFailed, "{result:?}");
        let witness = result.counterexample.unwrap();
        assert_eq!(witness.fault, "postcondition_violated");
        assert!(witness.violated_clause.starts_with("ensures[1]"));
        let available = witness.values["available"].parse::<u64>().unwrap();
        let requested = witness.values["requested"].parse::<u64>().unwrap();
        assert!(requested > available && available > 0);
        assert_eq!(queries.len(), 5);
        assert!(queries.iter().any(|q| q.clause == witness.violated_clause));
        for query in &queries {
            let expected = if query.clause == witness.violated_clause {
                "sat"
            } else {
                "unsat"
            };
            check_query(query, expected);
        }
    }

    #[test]
    fn bool_match_exports_reachable_second_arm_fault() {
        let src = "module m fn f(x: u64) -> u64 ensures |r| { r <= x } {
            match x == 0 { false => x, true => x - 1 }
        }";
        let (result, queries) = export(src, "f");
        assert_eq!(result.status, VerifyStatus::ProofFailed, "{result:?}");
        let witness = result.counterexample.unwrap();
        assert!(witness.fault.contains("u64_underflow"));
        assert_eq!(witness.values["x"], "0");
        let fault = queries
            .iter()
            .find(|q| q.clause == witness.violated_clause)
            .unwrap();
        check_query(fault, "sat");
    }

    #[test]
    fn signed_constant_mask_exports_as_linear_integer_arithmetic() {
        let src = "module m fn f(x: i64) -> i64 ensures |r| { r >= 0 } { x & 7 }";
        let (result, queries) = export(src, "f");
        assert_eq!(result.status, VerifyStatus::Proven, "{result:?}");
        assert_eq!(queries.len(), 1);
        let query = &queries[0];
        assert!(!query.problem.contains("int2bv"));
        assert!(!query.problem.contains("bv2int"));
        check_query(query, "unsat");
    }
}
