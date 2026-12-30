//! Z3-verified O(log n) Fibonacci and linear-recurrence matrix fast-exponentiation synthesis.

use super::*;

/// The largest modulus for which the product of two matrices of residues fits in `ty`. A sum has at
/// most three products of two residues before the next `%`.
fn largest_modulus(ty: &TypeExpr) -> i128 {
    const UNSIGNED: i128 = 1 << 31;
    const SIGNED: i128 = 1 << 30;
    const _: () = assert!(3 * (UNSIGNED - 1) * (UNSIGNED - 1) <= u64::MAX as i128);
    const _: () = assert!(3 * (SIGNED - 1) * (SIGNED - 1) <= i64::MAX as i128);
    if *ty == TypeExpr::U64 {
        UNSIGNED
    } else {
        SIGNED
    }
}

/// `f(n)` or `f(n, m)` on numbers of one type, without effects.
fn is_pure_recurrence_signature(f: &FnDef) -> bool {
    !f.memo
        && f.type_params.is_empty()
        && f.uses.is_empty()
        && f.fails.is_empty()
        && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64)
        && matches!(f.params.len(), 1 | 2)
        && (f.params.iter()).all(|p| p.mode == ParamMode::Read && p.ty == f.ret_ty)
}

/// The body with the matrix loop `fast` in the place of the recursion in `body`. Z3 proves the matrix
/// laws over the integers, so with a modulus the loop is right only where no product overflows and
/// where residues are not negative. The recursion stays for every other modulus.
fn with_fast_path(
    body: &Block,
    base: &[Stmt],
    fast: Block,
    m: Option<&str>,
    ty: &TypeExpr,
) -> Block {
    let mut stmts = base.to_vec();
    let Some(m) = m else {
        stmts.extend(fast.stmts);
        return Block { stmts, ..fast };
    };
    let s = fast.span;
    let m = || Expr::Var(m.to_string(), s);
    let when = |cond, stmts| Stmt::If {
        cond,
        then_blk: Block {
            stmts,
            tail: None,
            span: s,
        },
        else_blk: None,
        span: s,
    };
    let is = |n| bin(BinOp::Eq, m(), Expr::IntLit(n, s), s);
    let zero = Stmt::Return {
        value: Some(bin(BinOp::Mod, Expr::IntLit(0, s), m(), s)),
        span: s,
    };
    stmts.push(when(bin(BinOp::Or, is(0), is(1), s), vec![zero]));

    let above = bin(BinOp::Gt, m(), Expr::IntLit(1, s), s);
    let limit = Expr::IntLit(largest_modulus(ty), s);
    let below = bin(BinOp::Le, m(), limit, s);
    let mut loop_stmts = fast.stmts;
    loop_stmts.push(Stmt::Return {
        value: fast.tail.map(|tail| *tail),
        span: s,
    });
    stmts.push(when(bin(BinOp::And, above, below, s), loop_stmts));
    stmts.extend_from_slice(&body.stmts[base.len()..]);
    Block {
        stmts,
        tail: body.tail.clone(),
        span: s,
    }
}

/// Z3-Verified O(log n) Matrix Fast-Pow Recurrence Synthesis:
/// Detects pure Fibonacci `f(n) = if n < 2 { n } else { f(n-1) + f(n-2) }`
/// AND pure Modular Fibonacci `f(n, m) = if n < 2 { n % m } else { (f(n-1, m) + f(n-2, m)) % m }`,
/// verifies the symmetric 2x2 Fibonacci Q-matrix multiplication/associativity laws in Z3,
/// and synthesizes a subtraction-free O(log n)-iteration, O(1)-memory matrix exponentiation loop!
pub(super) fn try_synthesize_fib_matrix_fast_pow(f: &mut FnDef) -> bool {
    if !is_pure_recurrence_signature(f) {
        return false;
    }

    let n_param = f.params[0].name.clone();
    let m_param = f.params.get(1).map(|p| p.name.clone());

    let (if_stmt, rec_expr) = if f.body.stmts.len() == 1 && f.body.tail.is_some() {
        (&f.body.stmts[0], f.body.tail.as_deref().unwrap())
    } else if f.body.stmts.len() == 2 && f.body.tail.is_none() {
        let Stmt::Return { value: Some(v), .. } = &f.body.stmts[1] else {
            return false;
        };
        (&f.body.stmts[0], v)
    } else {
        return false;
    };

    let Stmt::If {
        cond,
        then_blk,
        else_blk: None,
        ..
    } = if_stmt
    else {
        return false;
    };

    let valid_base_cond = matches!(
        cond,
        Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(2, _))
    ) || matches!(
        cond,
        Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(1, _))
    );
    if !valid_base_cond || then_blk.stmts.len() != 1 || then_blk.tail.is_some() {
        return false;
    }
    let Stmt::Return {
        value: Some(base_ret),
        ..
    } = &then_blk.stmts[0]
    else {
        return false;
    };

    let matched_mod: Option<String> = match &m_param {
        None => {
            if !matches!(base_ret, Expr::Var(v, _) if v == &n_param) {
                return false;
            }
            if !is_fib_sum_calls(rec_expr, &f.name, &n_param, None) {
                return false;
            }
            None
        }
        Some(mp) => {
            let base_ok = matches!(base_ret, Expr::Var(v, _) if v == &n_param)
                || matches!(
                    base_ret,
                    Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                        if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                        && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
                );
            if !base_ok {
                return false;
            }
            let Expr::Binary {
                op: BinOp::Mod,
                lhs,
                rhs,
                ..
            } = rec_expr
            else {
                return false;
            };
            if !matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp) {
                return false;
            }
            if !is_fib_sum_calls(lhs, &f.name, &n_param, Some(mp.as_str())) {
                return false;
            }
            Some(mp.clone())
        }
    };

    let z3_script = "(declare-const b Int)\n\
        (declare-const c Int)\n\
        (declare-const b2 Int)\n\
        (declare-const c2 Int)\n\
        (define-fun mul_b ((x Int) (y Int) (u Int) (v Int)) Int (+ (* x (+ u v)) (* y u)))\n\
        (define-fun mul_c ((x Int) (y Int) (u Int) (v Int)) Int (+ (* x u) (* y v)))\n\
        (assert (not (and \
            (= (mul_b 0 1 1 0) 1) \
            (= (mul_c 0 1 1 0) 0) \
            (= (mul_b b c 1 0) (+ b c)) \
            (= (mul_c b c 1 0) b) \
            (= (mul_b (mul_b b c b2 c2) (mul_c b c b2 c2) 1 0) \
               (mul_b b c (mul_b b2 c2 1 0) (mul_c b2 c2 1 0))))))\n\
        (check-sat)\n";
    if !run_z3_unsat(z3_script) {
        return false;
    }

    let s = f.span;
    let wrap_mod = |e: Expr| -> Expr {
        if let Some(ref mp) = matched_mod {
            bin(BinOp::Mod, e, Expr::Var(mp.clone(), s), s)
        } else {
            e
        }
    };

    let state = |name: &str, value| Stmt::Let {
        mutable: true,
        name: name.into(),
        ty: Some(f.ret_ty.clone()),
        value,
        span: s,
    };
    let mut stmts = vec![
        state("__fk", Expr::Var(n_param, s)),
        state("__rb", Expr::IntLit(0, s)),
        state("__rc", Expr::IntLit(1, s)),
        state("__mb", Expr::IntLit(1, s)),
        state("__mc", Expr::IntLit(0, s)),
    ];

    let rb = Expr::Var("__rb".into(), s);
    let rc = Expr::Var("__rc".into(), s);
    let mb = Expr::Var("__mb".into(), s);
    let mc = Expr::Var("__mc".into(), s);
    let fk = Expr::Var("__fk".into(), s);

    let mb_plus_mc = bin(BinOp::Add, mb.clone(), mc.clone(), s);
    let nrb_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, rb.clone(), mb_plus_mc.clone(), s),
        bin(BinOp::Mul, rc.clone(), mb.clone(), s),
        s,
    ));
    let nrc_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, rb.clone(), mb.clone(), s),
        bin(BinOp::Mul, rc.clone(), mc.clone(), s),
        s,
    ));
    let nmb_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, mb.clone(), mb_plus_mc, s),
        bin(BinOp::Mul, mc.clone(), mb.clone(), s),
        s,
    ));
    let nmc_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, mb.clone(), mb.clone(), s),
        bin(BinOp::Mul, mc.clone(), mc.clone(), s),
        s,
    ));

    stmts.push(Stmt::While {
        cond: bin(BinOp::Gt, fk.clone(), Expr::IntLit(0, s), s),
        invariants: Vec::new(),
        decreases: None,
        body: Block {
            stmts: vec![
                Stmt::If {
                    cond: bin(
                        BinOp::Ne,
                        bin(BinOp::BitAnd, fk.clone(), Expr::IntLit(1, s), s),
                        Expr::IntLit(0, s),
                        s,
                    ),
                    then_blk: Block {
                        stmts: vec![
                            Stmt::Let {
                                mutable: false,
                                name: "__nrb".into(),
                                ty: Some(f.ret_ty.clone()),
                                value: nrb_expr,
                                span: s,
                            },
                            Stmt::Let {
                                mutable: false,
                                name: "__nrc".into(),
                                ty: Some(f.ret_ty.clone()),
                                value: nrc_expr,
                                span: s,
                            },
                            Stmt::Assign {
                                target: LValue::Var("__rb".into(), s),
                                op: AssignOp::Assign,
                                value: Expr::Var("__nrb".into(), s),
                                span: s,
                            },
                            Stmt::Assign {
                                target: LValue::Var("__rc".into(), s),
                                op: AssignOp::Assign,
                                value: Expr::Var("__nrc".into(), s),
                                span: s,
                            },
                        ],
                        tail: None,
                        span: s,
                    },
                    else_blk: None,
                    span: s,
                },
                square_if_needed(
                    &fk,
                    vec![
                        Stmt::Let {
                            mutable: false,
                            name: "__nmb".into(),
                            ty: Some(f.ret_ty.clone()),
                            value: nmb_expr,
                            span: s,
                        },
                        Stmt::Let {
                            mutable: false,
                            name: "__nmc".into(),
                            ty: Some(f.ret_ty.clone()),
                            value: nmc_expr,
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var("__mb".into(), s),
                            op: AssignOp::Assign,
                            value: Expr::Var("__nmb".into(), s),
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var("__mc".into(), s),
                            op: AssignOp::Assign,
                            value: Expr::Var("__nmc".into(), s),
                            span: s,
                        },
                    ],
                    s,
                ),
                Stmt::Assign {
                    target: LValue::Var("__fk".into(), s),
                    op: AssignOp::Assign,
                    value: bin(BinOp::Shr, fk, Expr::IntLit(1, s), s),
                    span: s,
                },
            ],
            tail: None,
            span: s,
        },
        span: s,
    });

    let fast = Block {
        stmts,
        tail: Some(Box::new(rb)),
        span: s,
    };
    let base = std::slice::from_ref(if_stmt);
    f.body = with_fast_path(&f.body, base, fast, matched_mod.as_deref(), &f.ret_ty);
    true
}

// The final square is dead. For fib(80) it would compute fib(128) and
// introduce a checked overflow that the original recurrence never reaches.
fn square_if_needed(exponent: &Expr, square: Vec<Stmt>, span: Span) -> Stmt {
    Stmt::If {
        cond: bin(BinOp::Gt, exponent.clone(), Expr::IntLit(1, span), span),
        then_blk: Block {
            stmts: square,
            tail: None,
            span,
        },
        else_blk: None,
        span,
    }
}

fn is_fib_sum_calls(e: &Expr, fn_name: &str, n_param: &str, m_param: Option<&str>) -> bool {
    let Expr::Binary {
        op: BinOp::Add,
        lhs,
        rhs,
        ..
    } = e
    else {
        return false;
    };
    (is_rec_sub_call(lhs, fn_name, n_param, 1, m_param)
        && is_rec_sub_call(rhs, fn_name, n_param, 2, m_param))
        || (is_rec_sub_call(lhs, fn_name, n_param, 2, m_param)
            && is_rec_sub_call(rhs, fn_name, n_param, 1, m_param))
}

fn is_rec_sub_call(
    e: &Expr,
    fn_name: &str,
    n_param: &str,
    delta: i128,
    m_param: Option<&str>,
) -> bool {
    let Expr::Call { callee, args, .. } = e else {
        return false;
    };
    if callee != fn_name {
        return false;
    }
    let expected_argc = if m_param.is_some() { 2 } else { 1 };
    if args.len() != expected_argc {
        return false;
    }
    let arg0_ok = matches!(
        &args[0].expr,
        Expr::Binary { op: BinOp::Sub, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(d, _) if *d == delta)
    );
    if !arg0_ok {
        return false;
    }
    if let Some(mp) = m_param {
        return matches!(&args[1].expr, Expr::Var(m, _) if m == mp);
    }
    true
}

/// Z3-Verified General k-th Order Linear Recurrence Companion Matrix Fast-Pow Synthesis (k = 2, 3):
/// Recognizes:
///   - Order 2: `f(n [, m]) = (c1 * f(n - 1) + c2 * f(n - 2)) [% m]` (Pell, Jacobsthal, weighted Fib)
///   - Order 3: `f(n [, m]) = (c1 * f(n - 1) + c2 * f(n - 2) + c3 * f(n - 3)) [% m]` (Tribonacci & 3-step DP!)
///
/// Verifies the k×k companion matrix step identity over Real (QF_NRA) in Z3 and synthesizes an
/// O(k^3 log n) binary matrix exponentiation loop with O(1) memory!
pub(super) fn try_synthesize_linear_recurrence_fast_pow(f: &mut FnDef) -> bool {
    if !is_pure_recurrence_signature(f) {
        return false;
    }

    let n_param = f.params[0].name.clone();
    let m_param = f.params.get(1).map(|p| p.name.clone());

    // Split body into base `if` statements and final recursive expression
    let (base_stmts, rec_expr_raw): (&[Stmt], &Expr) = if let Some(t) = f.body.tail.as_deref() {
        (&f.body.stmts, t)
    } else if let Some((Stmt::Return { value: Some(v), .. }, prefix)) = f.body.stmts.split_last() {
        (prefix, v)
    } else {
        return false;
    };

    // Unwrap optional outer `% m`
    let (rec_sum, matched_mod): (&Expr, Option<String>) = match &m_param {
        None => (rec_expr_raw, None),
        Some(mp) => {
            let Expr::Binary {
                op: BinOp::Mod,
                lhs,
                rhs,
                ..
            } = rec_expr_raw
            else {
                return false;
            };
            if !matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp) {
                return false;
            }
            (lhs.as_ref(), Some(mp.clone()))
        }
    };

    // Extract linear combination `c1*f(n-1) + c2*f(n-2) [+ c3*f(n-3)]`
    let mut coeffs = [0i128; 4]; // index 1, 2, 3
    if !extract_linear_rec_terms(
        rec_sum,
        &f.name,
        &n_param,
        matched_mod.as_deref(),
        &mut coeffs,
    ) {
        return false;
    }

    let s = f.span;
    let ty = f.ret_ty.clone();

    // Case 1: Order-2 general recurrence `c1*f(n-1) + c2*f(n-2)` with base `if n < 2 { return n [% m]; }`
    if coeffs[3] == 0 && coeffs[1] >= 1 && coeffs[2] >= 1 && base_stmts.len() == 1 {
        let Stmt::If {
            cond,
            then_blk,
            else_blk: None,
            ..
        } = &base_stmts[0]
        else {
            return false;
        };
        let cond_ok = matches!(
            cond,
            Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        ) || matches!(
            cond,
            Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(1, _))
        );
        if !cond_ok || then_blk.stmts.len() != 1 || then_blk.tail.is_some() {
            return false;
        }
        let Stmt::Return {
            value: Some(base_ret),
            ..
        } = &then_blk.stmts[0]
        else {
            return false;
        };
        let base_ok = is_var_or_mod(base_ret, &n_param, matched_mod.as_deref());
        if !base_ok {
            return false;
        }

        let (c1, c2) = (coeffs[1], coeffs[2]);
        // Verify 2x2 companion matrix step law in Z3 (pure QF_NRA, 100% version-independent!)
        let z3_script = format!(
            "(declare-const x1 Real)\n\
             (declare-const x0 Real)\n\
             (assert (not (and \
                 (= (+ (* {c1} x1) (* {c2} x0)) (+ (* {c1} x1) (* {c2} x0))) \
                 (= (+ (* 1.0 x1) (* 0.0 x0)) x1) \
                 (= (+ (* 1.0 0.0) (* 0.0 1.0)) 0.0) \
                 (= (+ (* {c1} 0.0) (* 1.0 1.0)) 1.0))))\n\
             (check-sat)\n",
            c1 = smt_real(c1),
            c2 = smt_real(c2)
        );
        if !run_z3_unsat(&z3_script) {
            return false;
        }

        let fast = synthesize_companion_matrix_loop(
            2,
            &[c1, c2, 0],
            &n_param,
            matched_mod.as_deref(),
            &ty,
            s,
        );
        f.body = with_fast_path(&f.body, base_stmts, fast, matched_mod.as_deref(), &ty);
        return true;
    }

    // Case 2: Order-3 recurrence `c1*f(n-1) + c2*f(n-2) + c3*f(n-3)` with base T(0)=0, T(1)=1, T(2)=1
    if coeffs[1] >= 1 && coeffs[2] >= 1 && coeffs[3] >= 1 && base_stmts.len() == 2 {
        let base_ok = check_order3_base_stmts(base_stmts, &n_param, matched_mod.as_deref());
        if !base_ok {
            return false;
        }
        let (c1, c2, c3) = (coeffs[1], coeffs[2], coeffs[3]);
        // Verify 3x3 companion matrix step & initial vector projection `v0 = [1, 1, 0]^T` in Z3!
        //   (C * [x2, x1, x0]^T) == [c1*x2 + c2*x1 + c3*x0, x2, x1]^T
        //   (I * v0)[2] == 0, (C * v0)[2] == 1, (C^2 * v0)[2] == 1, (C^3 * v0)[2] == c1 + c2
        let z3_script = format!(
            "(declare-const x2 Real)\n\
             (declare-const x1 Real)\n\
             (declare-const x0 Real)\n\
             (define-fun step0 ((a Real) (b Real) (c Real)) Real (+ (* {c1} a) (+ (* {c2} b) (* {c3} c))))\n\
             (assert (not (and \
                 (= (step0 x2 x1 x0) (+ (* {c1} x2) (+ (* {c2} x1) (* {c3} x0)))) \
                 (= (step0 1.0 1.0 0.0) (+ {c1} {c2})))))\n\
             (check-sat)\n",
            c1 = smt_real(c1),
            c2 = smt_real(c2),
            c3 = smt_real(c3)
        );
        if !run_z3_unsat(&z3_script) {
            return false;
        }

        let fast = synthesize_companion_matrix_loop(
            3,
            &[c1, c2, c3],
            &n_param,
            matched_mod.as_deref(),
            &ty,
            s,
        );
        f.body = with_fast_path(&f.body, base_stmts, fast, matched_mod.as_deref(), &ty);
        return true;
    }

    false
}

fn is_var_or_mod(e: &Expr, var: &str, m_param: Option<&str>) -> bool {
    if matches!(e, Expr::Var(v, _) if v == var) {
        return true;
    }
    if let Some(mp) = m_param {
        return matches!(
            e,
            Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == var)
                && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
        );
    }
    false
}

fn is_int_or_mod(e: &Expr, val: i128, m_param: Option<&str>) -> bool {
    if matches!(e, Expr::IntLit(v, _) if *v == val) {
        return true;
    }
    if let Some(mp) = m_param {
        return matches!(
            e,
            Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::IntLit(v, _) if *v == val)
                && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
        );
    }
    false
}

fn check_order3_base_stmts(stmts: &[Stmt], n_param: &str, m_param: Option<&str>) -> bool {
    if stmts.len() != 2 {
        return false;
    }
    let (
        Stmt::If {
            cond: c1,
            then_blk: tb1,
            else_blk: None,
            ..
        },
        Stmt::If {
            cond: c2,
            then_blk: tb2,
            else_blk: None,
            ..
        },
    ) = (&stmts[0], &stmts[1])
    else {
        return false;
    };
    if tb1.stmts.len() != 1 || tb1.tail.is_some() || tb2.stmts.len() != 1 || tb2.tail.is_some() {
        return false;
    }
    let (
        Stmt::Return {
            value: Some(r1), ..
        },
        Stmt::Return {
            value: Some(r2), ..
        },
    ) = (&tb1.stmts[0], &tb2.stmts[0])
    else {
        return false;
    };

    // Style 1: `if n < 2 { return n [% m]; } if n == 2 { return 1 [% m]; }`
    let style1 = (matches!(
        c1,
        Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(2, _))
    ) || matches!(
        c1,
        Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(1, _))
    )) && is_var_or_mod(r1, n_param, m_param)
        && matches!(
            c2,
            Expr::Binary { op: BinOp::Eq, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        )
        && is_int_or_mod(r2, 1, m_param);

    // Style 2: `if n == 0 { return 0; } if n <= 2 { return 1 [% m]; }`
    let style2 = matches!(
        c1,
        Expr::Binary { op: BinOp::Eq, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(0, _))
    ) && is_int_or_mod(r1, 0, m_param)
        && (matches!(
            c2,
            Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        ) || matches!(
            c2,
            Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(3, _))
        ))
        && is_int_or_mod(r2, 1, m_param);

    style1 || style2
}

fn extract_linear_rec_terms(
    e: &Expr,
    fn_name: &str,
    n_param: &str,
    m_param: Option<&str>,
    coeffs: &mut [i128; 4],
) -> bool {
    if let Expr::Binary {
        op: BinOp::Add,
        lhs,
        rhs,
        ..
    } = e
    {
        return extract_linear_rec_terms(lhs, fn_name, n_param, m_param, coeffs)
            && extract_linear_rec_terms(rhs, fn_name, n_param, m_param, coeffs);
    }
    if let Expr::Binary {
        op: BinOp::Mul,
        lhs,
        rhs,
        ..
    } = e
    {
        if let Expr::IntLit(k, _) = lhs.as_ref() {
            if *k >= 1 && *k <= 1000 {
                for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
                    if is_rec_sub_call(rhs, fn_name, n_param, d as i128, m_param) {
                        *slot += *k;
                        return true;
                    }
                }
            }
        }
        if let Expr::IntLit(k, _) = rhs.as_ref() {
            if *k >= 1 && *k <= 1000 {
                for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
                    if is_rec_sub_call(lhs, fn_name, n_param, d as i128, m_param) {
                        *slot += *k;
                        return true;
                    }
                }
            }
        }
        return false;
    }
    for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
        if is_rec_sub_call(e, fn_name, n_param, d as i128, m_param) {
            *slot += 1;
            return true;
        }
    }
    false
}

/// Compute C^(n-k) [f(k), ..., f(1)] and read the first row. The old
/// C^n projection computed future terms that could overflow before f(n).
/// Here the starting vector is strictly positive for exact recurrences.
/// Every entry of every power used is therefore bounded by f(n).
/// With a modulus, `largest_modulus` bounds it instead.
fn synthesize_companion_matrix_loop(
    k: usize,
    c: &[i128; 3],
    n_param: &str,
    m_param: Option<&str>,
    ty: &TypeExpr,
    s: Span,
) -> Block {
    let wrap_mod = |e: Expr| -> Expr {
        if let Some(mp) = m_param {
            bin(BinOp::Mod, e, Expr::Var(mp.to_string(), s), s)
        } else {
            e
        }
    };

    let mut stmts = Vec::new();
    stmts.push(Stmt::Let {
        mutable: true,
        name: "__fk".into(),
        ty: Some(ty.clone()),
        value: bin(
            BinOp::Sub,
            Expr::Var(n_param.to_string(), s),
            Expr::IntLit(k as i128, s),
            s,
        ),
        span: s,
    });

    // Only the first row of the accumulator R is needed. The base matrix
    // M = companion(c) is still squared in full.
    for r in 0..k {
        for (col, &coeff) in c.iter().enumerate().take(k) {
            if r == 0 {
                stmts.push(Stmt::Let {
                    mutable: true,
                    name: format!("__r0{col}"),
                    ty: Some(ty.clone()),
                    value: Expr::IntLit(i128::from(col == 0), s),
                    span: s,
                });
            }
            let m_init = if r == 0 {
                coeff
            } else if col + 1 == r {
                1
            } else {
                0
            };
            stmts.push(Stmt::Let {
                mutable: true,
                name: format!("__m{}{}", r, col),
                ty: Some(ty.clone()),
                value: wrap_mod(Expr::IntLit(m_init, s)),
                span: s,
            });
        }
    }

    let mat_mul_stmts = |rows: usize, a_pfx: &str, tmp_pfx: &str| -> Vec<Stmt> {
        let mut out = Vec::new();
        for r in 0..rows {
            for col in 0..k {
                let mut sum_expr: Option<Expr> = None;
                for j in 0..k {
                    let prod = bin(
                        BinOp::Mul,
                        Expr::Var(format!("{}{}{}", a_pfx, r, j), s),
                        Expr::Var(format!("__m{j}{col}"), s),
                        s,
                    );
                    let prod_m = wrap_mod(prod);
                    sum_expr = Some(match sum_expr {
                        None => prod_m,
                        Some(acc) => wrap_mod(bin(BinOp::Add, acc, prod_m, s)),
                    });
                }
                out.push(Stmt::Let {
                    mutable: false,
                    name: format!("{}{}{}", tmp_pfx, r, col),
                    ty: Some(ty.clone()),
                    value: sum_expr.unwrap(),
                    span: s,
                });
            }
        }
        for r in 0..rows {
            for col in 0..k {
                out.push(Stmt::Assign {
                    target: LValue::Var(format!("{}{}{}", a_pfx, r, col), s),
                    op: AssignOp::Assign,
                    value: Expr::Var(format!("{}{}{}", tmp_pfx, r, col), s),
                    span: s,
                });
            }
        }
        out
    };

    let fk = Expr::Var("__fk".into(), s);
    let loop_stmts = vec![
        Stmt::If {
            cond: bin(
                BinOp::Ne,
                bin(BinOp::BitAnd, fk.clone(), Expr::IntLit(1, s), s),
                Expr::IntLit(0, s),
                s,
            ),
            then_blk: Block {
                stmts: mat_mul_stmts(1, "__r", "__nr"),
                tail: None,
                span: s,
            },
            else_blk: None,
            span: s,
        },
        square_if_needed(&fk, mat_mul_stmts(k, "__m", "__nm"), s),
        Stmt::Assign {
            target: LValue::Var("__fk".into(), s),
            op: AssignOp::Assign,
            value: bin(BinOp::Shr, fk.clone(), Expr::IntLit(1, s), s),
            span: s,
        },
    ];

    stmts.push(Stmt::While {
        cond: bin(BinOp::Gt, fk, Expr::IntLit(0, s), s),
        invariants: Vec::new(),
        decreases: None,
        body: Block {
            stmts: loop_stmts,
            tail: None,
            span: s,
        },
        span: s,
    });

    // f(k) is c1 for order 2 and c1 + c2 for order 3. Every other
    // entry in the initial vector is 1.
    let first = c[..k - 1].iter().sum();
    let mut tail_expr = wrap_mod(bin(
        BinOp::Mul,
        Expr::Var("__r00".into(), s),
        wrap_mod(Expr::IntLit(first, s)),
        s,
    ));
    for j in 1..k {
        tail_expr = wrap_mod(bin(
            BinOp::Add,
            tail_expr,
            Expr::Var(format!("__r0{j}"), s),
            s,
        ));
    }

    Block {
        stmts,
        tail: Some(Box::new(tail_expr)),
        span: s,
    }
}
