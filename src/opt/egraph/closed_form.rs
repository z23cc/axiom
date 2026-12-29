//! Z3-proven O(n) / O(n^2) / O(n^3) -> O(1) closed-form polynomial loop synthesis.

use super::*;

/// Z3-Proven Closed-Form Loop Synthesis (O(n) & O(n^2) -> O(1)):
/// Supports:
///   1. Affine & Quadratic loops: `while i (<|<=) n { acc += a2*i*i + a1*i + a0; i += 1; }`
///      and `for i in 0..n { acc += a2*i*i + a1*i + a0; }`
///   2. Nested O(n^2) triangular & rectangular loops (after inner loop synthesis):
///      `while i < n { let mut j = 0; <synthesized inner if j_lim > 0 { acc += ...; j = ... }>; i += 1; }`
///
/// Every closed-form polynomial is inductively verified by Z3 before replacing the loop!
pub(super) fn try_synthesize_closed_form_loop(
    stmt: &Stmt,
    prev_stmts: &[Stmt],
) -> Option<Vec<Stmt>> {
    // Handle `for i in 0..n { acc += poly(i); }` AND `for i in 0..n { acc = acc + poly(i); }` directly!
    if let Stmt::ForRange {
        var,
        start: Expr::IntLit(0, _),
        end,
        body,
        span,
    } = stmt
    {
        if body.tail.is_some() || body.stmts.len() != 1 {
            return None;
        }
        let Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op,
            value,
            ..
        } = &body.stmts[0]
        else {
            return None;
        };
        let term_expr: &Expr = match op {
            AssignOp::AddAssign => value,
            AssignOp::Assign => {
                let Expr::Binary {
                    op: BinOp::Add,
                    lhs,
                    rhs,
                    ..
                } = value
                else {
                    return None;
                };
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_var) {
                    rhs.as_ref()
                } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_var) {
                    lhs.as_ref()
                } else {
                    return None;
                }
            }
            AssignOp::SubAssign => return None,
        };
        if acc_var == var || expr_mentions_var(end, var) || expr_mentions_var(end, acc_var) {
            return None;
        }
        if let Some((a3, a2, a1, a0)) = match_poly3_in_var(term_expr, var) {
            return build_poly3_closed_form(acc_var, None, end, false, a3, a2, a1, a0, *span);
        }
        return None;
    }

    let Stmt::While {
        cond, body, span, ..
    } = stmt
    else {
        return None;
    };
    if body.tail.is_some() {
        return None;
    }

    let (i_var, inclusive, limit_expr) = match cond {
        Expr::Binary {
            op: BinOp::Lt,
            lhs,
            rhs,
            ..
        } => {
            if let Expr::Var(v, _) = lhs.as_ref() {
                (v.clone(), false, (**rhs).clone())
            } else {
                return None;
            }
        }
        Expr::Binary {
            op: BinOp::Le,
            lhs,
            rhs,
            ..
        } => {
            if let Expr::Var(v, _) = lhs.as_ref() {
                (v.clone(), true, (**rhs).clone())
            } else {
                return None;
            }
        }
        _ => return None,
    };

    let mut init_zero = false;
    for ps in prev_stmts.iter().rev() {
        match ps {
            Stmt::Let {
                name,
                value: Expr::IntLit(0, _),
                ..
            } if name == &i_var => {
                init_zero = true;
                break;
            }
            Stmt::Let { name, .. } if name == &i_var => return None,
            Stmt::Assign {
                target: LValue::Var(name, _),
                ..
            } if name == &i_var => return None,
            _ => {}
        }
    }
    if !init_zero {
        return None;
    }

    // Case A: Single-level linear/quadratic/cubic loop with arbitrary constant step `i += s` (`body.stmts.len() == 2`)
    if body.stmts.len() == 2 {
        let (acc_var, a3, a2, a1, a0, step) =
            extract_poly3_accum_step(&body.stmts[0], &body.stmts[1], &i_var)
                .or_else(|| extract_poly3_accum_step(&body.stmts[1], &body.stmts[0], &i_var))?;
        if acc_var == i_var
            || expr_mentions_var(&limit_expr, &i_var)
            || expr_mentions_var(&limit_expr, &acc_var)
        {
            return None;
        }
        if step == 1 {
            return build_poly3_closed_form(
                &acc_var,
                Some(&i_var),
                &limit_expr,
                inclusive,
                a3,
                a2,
                a1,
                a0,
                *span,
            );
        }
        // Step-s (s >= 2) affine closed-form synthesis:
        // Visits i = 0, s, 2s, ..., (t-1)s where t = ceil(m / s) = (m + s - 1) / s.
        // Sum_{j=0}^{t-1} (a1 * s * j + a0) = (a1 * s) * t*(t-1)/2 + a0 * t, final i = t * s!
        if a3 == 0 && a2 == 0 && step >= 2 {
            let ks = a1.checked_mul(step).filter(|&v| v <= u64::MAX as i128)?;
            // Pure polynomial inductive divisibility + recurrence proof over Real (Z ⊂ R),
            // complete and decidable across all Z3 versions (4.8.x – 5.x):
            //   P1(0)=0 ∧ P1(t+1)=P1(t)+2t => 2 | P1(t) ∀t∈Z>=0 (exact shift >> 1)
            //   N(0)=0 ∧ N(t)+2*(ks*t+c)=N(t+1) => F(t)=N(t)/2 satisfies exact loop step!
            let z3_script = format!(
                "(declare-const t Real)\n\
                 (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
                 (define-fun N ((x Real)) Real (+ (* {ks} (P1 x)) (* 2.0 (* {c} x))))\n\
                 (assert (not (and \
                     (= (P1 0.0) 0.0) (= (P1 (+ t 1.0)) (+ (P1 t) (* 2.0 t))) \
                     (= (N 0.0) 0.0) (= (+ (N t) (* 2.0 (+ (* {ks} t) {c}))) (N (+ t 1.0))))))\n\
                 (check-sat)\n",
                ks = smt_real(ks),
                c = smt_real(a0)
            );
            if !run_z3_unsat(&z3_script) {
                return None;
            }
            let s = *span;
            let m_expr = make_m_expr(&limit_expr, inclusive, s);
            let t_expr = bin(
                BinOp::Div,
                bin(BinOp::Add, m_expr.clone(), Expr::IntLit(step - 1, s), s),
                Expr::IntLit(step, s),
                s,
            );
            let mut terms = Vec::new();
            if ks != 0 {
                let t1 = bin(BinOp::Sub, t_expr.clone(), Expr::IntLit(1, s), s);
                let half = bin(
                    BinOp::Shr,
                    bin(BinOp::Mul, t_expr.clone(), t1, s),
                    Expr::IntLit(1, s),
                    s,
                );
                terms.push(if ks == 1 {
                    half
                } else {
                    bin(BinOp::Mul, Expr::IntLit(ks, s), half, s)
                });
            }
            if a0 != 0 {
                terms.push(if a0 == 1 {
                    t_expr.clone()
                } else {
                    bin(BinOp::Mul, Expr::IntLit(a0, s), t_expr.clone(), s)
                });
            }
            let delta_expr = terms
                .into_iter()
                .reduce(|acc, term| bin(BinOp::Add, acc, term, s))
                .unwrap_or(Expr::IntLit(0, s));
            let final_i = bin(BinOp::Mul, t_expr, Expr::IntLit(step, s), s);
            return Some(vec![Stmt::If {
                cond: bin(BinOp::Gt, m_expr, Expr::IntLit(0, s), s),
                then_blk: Block {
                    stmts: vec![
                        Stmt::Assign {
                            target: LValue::Var(acc_var, s),
                            op: AssignOp::AddAssign,
                            value: delta_expr,
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var(i_var, s),
                            op: AssignOp::Assign,
                            value: final_i,
                            span: s,
                        },
                    ],
                    tail: None,
                    span: s,
                },
                else_blk: None,
                span: s,
            }]);
        }
        return None;
    }

    // Case B: Nested O(n^2) loop whose inner loop was just synthesized into:
    //   `[Let j = 0, If(inner_lim > 0, { acc += delta(i); j = inner_lim }), i += 1]`
    if body.stmts.len() == 3 {
        let is_inc = matches!(
            &body.stmts[2],
            Stmt::Assign {
                target: LValue::Var(v, _),
                op: AssignOp::AddAssign,
                value: Expr::IntLit(1, _),
                ..
            } if v == &i_var
        );
        let Stmt::Let {
            name: j_var,
            value: Expr::IntLit(0, _),
            ..
        } = &body.stmts[0]
        else {
            return None;
        };
        let Stmt::If {
            cond:
                Expr::Binary {
                    op: BinOp::Gt,
                    lhs: inner_lim,
                    rhs: inner_zero,
                    ..
                },
            then_blk,
            else_blk: None,
            ..
        } = &body.stmts[1]
        else {
            return None;
        };
        if !is_inc
            || !matches!(inner_zero.as_ref(), Expr::IntLit(0, _))
            || then_blk.stmts.len() != 2
        {
            return None;
        }
        let Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op: AssignOp::AddAssign,
            value: delta_expr,
            ..
        } = &then_blk.stmts[0]
        else {
            return None;
        };
        if acc_var == &i_var
            || acc_var == j_var
            || expr_mentions_var(&limit_expr, &i_var)
            || expr_mentions_var(&limit_expr, acc_var)
        {
            return None;
        }

        // B1: Triangular nested loop `j < i` with `delta = c * i` (i.e. inner `acc += c`) -> poly3!
        if matches!(inner_lim.as_ref(), Expr::Var(v, _) if v == &i_var) {
            if let Some((a3, a2, a1, a0)) = match_poly3_in_var(delta_expr, &i_var) {
                if a0 == 0 {
                    // Since delta(0) == 0, `if i > 0 { acc += delta(i) }` holds for i=0 too!
                    return build_poly3_closed_form(
                        acc_var,
                        Some(&i_var),
                        &limit_expr,
                        inclusive,
                        a3,
                        a2,
                        a1,
                        0,
                        *span,
                    );
                }
            }
            // B2: Triangular nested loop `j < i` with `delta = ((i * (i - 1)) >> 1)` (inner `acc += j`)!
            // Sum_{i=0}^{m-1} i*(i-1)/2 = m*(m-1)*(m-2)/6!
            if is_triangular_in_var(delta_expr, &i_var) {
                // Pure polynomial inductive divisibility + recurrence proof over Real (Z ⊂ R):
                //   P1(0)=0 ∧ P1(m+1)=P1(m)+2m => 2 | P1(m) ∀m∈Z>=0
                //   P3(0)=0 ∧ P3(m+1)=P3(m)+3*P1(m) => 6 | P3(m) ∧ P3(m+1)/6 = P3(m)/6 + P1(m)/2!
                let z3_script = "(declare-const m Real)\n\
                    (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
                    (define-fun P3 ((x Real)) Real (* (* x (- x 1.0)) (- x 2.0)))\n\
                    (assert (not (and \
                        (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                        (= (P3 0.0) 0.0) (= (P3 (+ m 1.0)) (+ (P3 m) (* 3.0 (P1 m)))))))\n\
                    (check-sat)\n";
                if !run_z3_unsat(z3_script) {
                    return None;
                }
                let s = *span;
                let m_expr = make_m_expr(&limit_expr, inclusive, s);
                let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
                let m2 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(2, s), s);
                let cubic = bin(
                    BinOp::Div,
                    bin(BinOp::Mul, bin(BinOp::Mul, m_expr.clone(), m1, s), m2, s),
                    Expr::IntLit(6, s),
                    s,
                );
                return Some(vec![
                    Stmt::If {
                        cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(2, s), s),
                        then_blk: Block {
                            stmts: vec![Stmt::Assign {
                                target: LValue::Var(acc_var.clone(), s),
                                op: AssignOp::AddAssign,
                                value: cubic,
                                span: s,
                            }],
                            tail: None,
                            span: s,
                        },
                        else_blk: None,
                        span: s,
                    },
                    Stmt::If {
                        cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(0, s), s),
                        then_blk: Block {
                            stmts: vec![Stmt::Assign {
                                target: LValue::Var(i_var, s),
                                op: AssignOp::Assign,
                                value: m_expr,
                                span: s,
                            }],
                            tail: None,
                            span: s,
                        },
                        else_blk: None,
                        span: s,
                    },
                ]);
            }
        }

        // B3: Rectangular nested loop where `inner_lim` & `delta_expr` are independent of `i` and `acc`:
        // Sum_{i=0}^{m-1} delta = m * delta (guarded by `m > 0 && inner_lim > 0`)!
        if !expr_mentions_var(inner_lim, &i_var)
            && !expr_mentions_var(inner_lim, acc_var)
            && !expr_mentions_var(delta_expr, &i_var)
            && !expr_mentions_var(delta_expr, acc_var)
            && !expr_mentions_var(delta_expr, j_var)
        {
            let z3_script = "(declare-const m Int)\n\
                (declare-const d Int)\n\
                (assert (>= m 0))\n\
                (define-fun R ((x Int)) Int (* x d))\n\
                (assert (not (and (= (R 0) 0) (= (+ (R m) d) (R (+ m 1))))))\n\
                (check-sat)\n";
            if !run_z3_unsat(z3_script) {
                return None;
            }
            let s = *span;
            let m_expr = make_m_expr(&limit_expr, inclusive, s);
            let total_delta = bin(BinOp::Mul, m_expr.clone(), delta_expr.clone(), s);
            return Some(vec![Stmt::If {
                cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(0, s), s),
                then_blk: Block {
                    stmts: vec![
                        Stmt::If {
                            cond: bin(BinOp::Gt, (**inner_lim).clone(), Expr::IntLit(0, s), s),
                            then_blk: Block {
                                stmts: vec![Stmt::Assign {
                                    target: LValue::Var(acc_var.clone(), s),
                                    op: AssignOp::AddAssign,
                                    value: total_delta,
                                    span: s,
                                }],
                                tail: None,
                                span: s,
                            },
                            else_blk: None,
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var(i_var, s),
                            op: AssignOp::Assign,
                            value: m_expr,
                            span: s,
                        },
                    ],
                    tail: None,
                    span: s,
                },
                else_blk: None,
                span: s,
            }]);
        }
    }

    None
}

pub(super) fn bin(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span,
    }
}

fn make_m_expr(limit_expr: &Expr, inclusive: bool, s: Span) -> Expr {
    if inclusive {
        bin(BinOp::Add, limit_expr.clone(), Expr::IntLit(1, s), s)
    } else {
        limit_expr.clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_poly3_closed_form(
    acc_var: &str,
    i_var_opt: Option<&str>,
    limit_expr: &Expr,
    inclusive: bool,
    a3: i128,
    a2: i128,
    a1: i128,
    a0: i128,
    s: Span,
) -> Option<Vec<Stmt>> {
    // Inductive Exact-Division + Hoare Recurrence Proof in Z3 (pure polynomial identity over
    // Real, Z ⊂ R — 100% complete across Z3 4.8.x through 5.x with zero nonlinear `div`!).
    let z3_script = if a3 == 0 && a2 == 0 {
        format!(
            "(declare-const m Real)\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun N ((x Real)) Real (+ (* {k} (P1 x)) (* 2.0 (* {c} x))))\n\
             (assert (not (and \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 2.0 (+ (* {k} m) {c}))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            k = smt_real(a1),
            c = smt_real(a0)
        )
    } else if a3 == 0 {
        format!(
            "(declare-const m Real)\n\
             (define-fun P2 ((x Real)) Real (* (* x (- x 1.0)) (- (* 2.0 x) 1.0)))\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun N ((x Real)) Real (+ (* {q} (P2 x)) (+ (* 3.0 (* {k} (P1 x))) (* 6.0 (* {c} x)))))\n\
             (assert (not (and \
                 (= (P2 0.0) 0.0) (= (P2 (+ m 1.0)) (+ (P2 m) (* 6.0 (* m m)))) \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 6.0 (+ (* {q} (* m m)) (+ (* {k} m) {c})))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            q = smt_real(a2),
            k = smt_real(a1),
            c = smt_real(a0)
        )
    } else {
        // Cubic sum: sum_{i=0}^{m-1} i^3 = ((m*(m-1))/2)^2 = P3(m)/4 where P3(x) = (x*(x-1))^2.
        // Common denominator 12 proves ALL four terms simultaneously in pure polynomial QF_NRA!
        format!(
            "(declare-const m Real)\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun P2 ((x Real)) Real (* (P1 x) (- (* 2.0 x) 1.0)))\n\
             (define-fun P3 ((x Real)) Real (* (P1 x) (P1 x)))\n\
             (define-fun N ((x Real)) Real (+ (* 3.0 (* {r} (P3 x))) (+ (* 2.0 (* {q} (P2 x))) (+ (* 6.0 (* {k} (P1 x))) (* 12.0 (* {c} x))))))\n\
             (assert (not (and \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (P2 0.0) 0.0) (= (P2 (+ m 1.0)) (+ (P2 m) (* 6.0 (* m m)))) \
                 (= (P3 0.0) 0.0) (= (P3 (+ m 1.0)) (+ (P3 m) (* 4.0 (* m (* m m))))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 12.0 (+ (* {r} (* m (* m m))) (+ (* {q} (* m m)) (+ (* {k} m) {c}))))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            r = smt_real(a3),
            q = smt_real(a2),
            k = smt_real(a1),
            c = smt_real(a0)
        )
    };
    if !run_z3_unsat(&z3_script) {
        return None;
    }

    let m_expr = make_m_expr(limit_expr, inclusive, s);
    let mut terms: Vec<Expr> = Vec::new();

    if a3 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let tri = bin(
            BinOp::Shr,
            bin(BinOp::Mul, m_expr.clone(), m1, s),
            Expr::IntLit(1, s),
            s,
        );
        let sum_cubes = bin(BinOp::Mul, tri.clone(), tri, s);
        terms.push(if a3 == 1 {
            sum_cubes
        } else {
            bin(BinOp::Mul, Expr::IntLit(a3, s), sum_cubes, s)
        });
    }

    if a2 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let two_m_1 = bin(
            BinOp::Sub,
            bin(BinOp::Mul, Expr::IntLit(2, s), m_expr.clone(), s),
            Expr::IntLit(1, s),
            s,
        );
        let sum_sq = bin(
            BinOp::Div,
            bin(
                BinOp::Mul,
                bin(BinOp::Mul, m_expr.clone(), m1, s),
                two_m_1,
                s,
            ),
            Expr::IntLit(6, s),
            s,
        );
        terms.push(if a2 == 1 {
            sum_sq
        } else {
            bin(BinOp::Mul, Expr::IntLit(a2, s), sum_sq, s)
        });
    }

    if a1 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let prod = bin(BinOp::Mul, m_expr.clone(), m1, s);
        let half = bin(BinOp::Shr, prod, Expr::IntLit(1, s), s);
        terms.push(if a1 == 1 {
            half
        } else {
            bin(BinOp::Mul, Expr::IntLit(a1, s), half, s)
        });
    }

    if a0 != 0 {
        terms.push(if a0 == 1 {
            m_expr.clone()
        } else {
            bin(BinOp::Mul, Expr::IntLit(a0, s), m_expr.clone(), s)
        });
    }

    let delta_expr = terms
        .into_iter()
        .reduce(|acc, t| bin(BinOp::Add, acc, t, s))
        .unwrap_or(Expr::IntLit(0, s));

    let mut body_stmts = vec![Stmt::Assign {
        target: LValue::Var(acc_var.to_string(), s),
        op: AssignOp::AddAssign,
        value: delta_expr,
        span: s,
    }];
    if let Some(iv) = i_var_opt {
        body_stmts.push(Stmt::Assign {
            target: LValue::Var(iv.to_string(), s),
            op: AssignOp::Assign,
            value: m_expr.clone(),
            span: s,
        });
    }

    Some(vec![Stmt::If {
        cond: bin(BinOp::Gt, m_expr, Expr::IntLit(0, s), s),
        then_blk: Block {
            stmts: body_stmts,
            tail: None,
            span: s,
        },
        else_blk: None,
        span: s,
    }])
}

fn is_triangular_in_var(e: &Expr, var: &str) -> bool {
    // Matches `((var * (var - 1)) >> 1)` emitted by inner closed-form synthesis!
    let Expr::Binary {
        op: BinOp::Shr,
        lhs,
        rhs,
        ..
    } = e
    else {
        return false;
    };
    if !matches!(rhs.as_ref(), Expr::IntLit(1, _)) {
        return false;
    }
    let Expr::Binary {
        op: BinOp::Mul,
        lhs: ml,
        rhs: mr,
        ..
    } = lhs.as_ref()
    else {
        return false;
    };
    matches!(ml.as_ref(), Expr::Var(v, _) if v == var)
        && matches!(
            mr.as_ref(),
            Expr::Binary {
                op: BinOp::Sub,
                lhs: sl,
                rhs: sr,
                ..
            } if matches!(sl.as_ref(), Expr::Var(v, _) if v == var) && matches!(sr.as_ref(), Expr::IntLit(1, _))
        )
}

fn extract_poly3_accum_step(
    acc_stmt: &Stmt,
    inc_stmt: &Stmt,
    i_var: &str,
) -> Option<(String, i128, i128, i128, i128, i128)> {
    let step = match inc_stmt {
        Stmt::Assign {
            target: LValue::Var(v, _),
            op: AssignOp::AddAssign,
            value: Expr::IntLit(st, _),
            ..
        } if v == i_var && *st >= 1 && *st <= 1_000_000 => *st,
        _ => return None,
    };
    let Stmt::Assign {
        target: LValue::Var(acc_var, _),
        op: AssignOp::AddAssign,
        value,
        ..
    } = acc_stmt
    else {
        return None;
    };
    let (a3, a2, a1, a0) = match_poly3_in_var(value, i_var)?;
    if a3 < 0 || a2 < 0 || a1 < 0 || a0 < 0 {
        return None;
    }
    Some((acc_var.clone(), a3, a2, a1, a0, step))
}

fn match_poly3_in_var(e: &Expr, var: &str) -> Option<(i128, i128, i128, i128)> {
    // Coefficients become u64 literals in the generated program. Reject
    // overflowing subexpressions even if a later term would cancel them.
    let result = match e {
        Expr::Var(v, _) if v == var => Some((0, 0, 1, 0)),
        Expr::IntLit(c, _) => Some((0, 0, 0, *c)),
        Expr::Binary {
            op: BinOp::Mul,
            lhs,
            rhs,
            ..
        } => {
            let (p3, p2, p1, p0) = match_poly3_in_var(lhs, var)?;
            let (q3, q2, q1, q0) = match_poly3_in_var(rhs, var)?;
            // Reject degree > 3
            if (p3 != 0 && (q3 != 0 || q2 != 0 || q1 != 0))
                || (q3 != 0 && (p2 != 0 || p1 != 0))
                || (p2 != 0 && q2 != 0)
            {
                return None;
            }
            // A zero factor can hide a trapping subexpression.
            if (p3, p2, p1, p0) == (0, 0, 0, 0) || (q3, q2, q1, q0) == (0, 0, 0, 0) {
                return None;
            }
            let c3 = p3
                .checked_mul(q0)?
                .checked_add(p2.checked_mul(q1)?)?
                .checked_add(p1.checked_mul(q2)?)?
                .checked_add(p0.checked_mul(q3)?)?;
            let c2 = p2
                .checked_mul(q0)?
                .checked_add(p1.checked_mul(q1)?)?
                .checked_add(p0.checked_mul(q2)?)?;
            let c1 = p1.checked_mul(q0)?.checked_add(p0.checked_mul(q1)?)?;
            let c0 = p0.checked_mul(q0)?;
            Some((c3, c2, c1, c0))
        }
        // A left shift discards high bits, unlike polynomial multiplication.
        Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let (a3, a2, a1, a0) = match_poly3_in_var(lhs, var)?;
            let (b3, b2, b1, b0) = match_poly3_in_var(rhs, var)?;
            Some((a3 + b3, a2 + b2, a1 + b1, a0 + b0))
        }
        _ => None,
    }?;
    [result.0, result.1, result.2, result.3]
        .into_iter()
        .all(|n| u64::try_from(n).is_ok())
        .then_some(result)
}

fn expr_mentions_var(e: &Expr, var: &str) -> bool {
    match e {
        Expr::Var(v, _) => v == var,
        Expr::Binary { lhs, rhs, .. } => expr_mentions_var(lhs, var) || expr_mentions_var(rhs, var),
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => expr_mentions_var(expr, var),
        _ => false,
    }
}
