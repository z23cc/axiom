//! Z3-proven O(n) / O(n^2) / O(n^3) -> O(1) closed-form polynomial loop synthesis.

use super::*;

/// Z3-Proven Closed-Form Loop Synthesis (O(n) & O(n^2) -> O(1)):
/// Supports:
///   1. Affine & Quadratic loops: `while i (<|<=) n { acc += a2*i*i + a1*i + a0; i += 1; }`
///      and `for i in 0..n { acc += a2*i*i + a1*i + a0; }`
///   2. Nested O(n^2) triangular & rectangular loops (after inner loop synthesis):
///      `while i < n { let mut j = 0; <synthesized inner if j_lim > 0 { acc += ...; j = ... }>; i += 1; }`
///
/// Every closed-form polynomial is inductively verified by Z3 before replacing the loop! Z3 only sees
/// the polynomial, over the reals. The rest is for the code here to make sure of:
///   - The loop adds up this polynomial, from 0, and does nothing else.
///   - The total, the variable and the limits are `u64`. All terms are then positive, so the total
///     only grows, and the loop overflows exactly if its last total does not fit. A signed total can
///     take a sum of terms that does not fit, or meet a limit below 0.
///   - No intermediate value of the formula is larger than one that the loop computes, so that the
///     formula overflows only if the loop does.
pub(super) fn try_synthesize_closed_form_loop(
    stmt: &Stmt,
    prev_stmts: &[Stmt],
    scope: &U64Scope<'_>,
) -> Option<Vec<Stmt>> {
    let is_u64_var = |name: &str| scope.is_u64(&Expr::Var(name.into(), Span::default()));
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
        if acc_var == var || !is_fixed(end, &[var, acc_var]) {
            return None;
        }
        if !is_u64_var(acc_var) || !scope.is_u64(end) {
            return None;
        }
        let term = match_poly3_in_var(term_expr, var)?;
        return build_poly3_closed_form(acc_var, None, end, false, term, *span);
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

    if !starts_at_zero(&i_var, prev_stmts) || !is_u64_var(&i_var) || !scope.is_u64(&limit_expr) {
        return None;
    }

    // Case A: Single-level linear/quadratic/cubic loop with arbitrary constant step `i += s` (`body.stmts.len() == 2`)
    if body.stmts.len() == 2 {
        let add_then_step = extract_poly3_accum_step(&body.stmts[0], &body.stmts[1], &i_var);
        let (acc_var, term, step) = match add_then_step {
            Some(found) => found,
            None => {
                let (acc_var, term, step) =
                    extract_poly3_accum_step(&body.stmts[1], &body.stmts[0], &i_var)?;
                // It adds the term of the next `i`.
                (acc_var, shifted(term, step)?, step)
            }
        };
        if acc_var == i_var || !is_fixed(&limit_expr, &[&i_var, &acc_var]) {
            return None;
        }
        if !is_u64_var(&acc_var) {
            return None;
        }
        if step == 1 {
            return build_poly3_closed_form(
                &acc_var,
                Some(&i_var),
                &limit_expr,
                inclusive,
                term,
                *span,
            );
        }
        // Step-s (s >= 2) affine closed-form synthesis:
        // Visits i = 0, s, 2s, ..., (t-1)s where t = ceil(m / s) = (m - 1) / s + 1 for m > 0.
        // `m + s - 1` can overflow, but nothing in this form can.
        // Sum_{j=0}^{t-1} (a1 * s * j + a0) = (a1 * s) * t*(t-1)/2 + a0 * t, final i = t * s!
        let (a3, a2, a1, a0) = term;
        if a3 == 0 && a2 == 0 && step >= 2 {
            let (_, _, ks, _) = u64_factors((0, 0, a1 * step, 0))?;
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
            let last = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
            let rounds = bin(BinOp::Div, last, Expr::IntLit(step, s), s);
            let t_expr = bin(BinOp::Add, rounds, Expr::IntLit(1, s), s);
            let mut terms = Vec::new();
            if ks != 0 {
                let half = triangular(&t_expr, s);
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
        if !is_inc || !matches!(inner_zero.as_ref(), Expr::IntLit(0, _)) || then_blk.tail.is_some()
        {
            return None;
        }
        let [
            Stmt::Assign {
                target: LValue::Var(acc_var, _),
                op: AssignOp::AddAssign,
                value: delta_expr,
                ..
            },
            Stmt::Assign {
                target: LValue::Var(counter, _),
                op: AssignOp::Assign,
                value: counter_end,
                ..
            },
        ] = &then_blk.stmts[..]
        else {
            return None;
        };
        // The same form can be in the source, too, with something else in the place of `j`.
        if counter != j_var || !is_same(counter_end, inner_lim) {
            return None;
        }
        if acc_var == &i_var
            || acc_var == j_var
            || !is_fixed(&limit_expr, &[&i_var, acc_var, j_var])
        {
            return None;
        }
        if !is_u64_var(acc_var) || !scope.is_u64(inner_lim) || !scope.is_u64(delta_expr) {
            return None;
        }

        // B1: Triangular nested loop `j < i` with `delta = c * i` (i.e. inner `acc += c`) -> poly3!
        if matches!(inner_lim.as_ref(), Expr::Var(v, _) if v == &i_var) {
            if let Some(term) = match_poly3_in_var(delta_expr, &i_var)
                && term.3 == 0
            {
                // Since delta(0) == 0, `if i > 0 { acc += delta(i) }` holds for i=0 too!
                return build_poly3_closed_form(
                    acc_var,
                    Some(&i_var),
                    &limit_expr,
                    inclusive,
                    term,
                    *span,
                );
            }
            // B2: Triangular nested loop `j < i` with `delta = i * (i - 1) / 2` (inner `acc += j`)!
            // Sum_{i=0}^{m-1} i*(i-1)/2 = m*(m-1)*(m-2)/6!
            if is_same(delta_expr, &triangular(inner_lim, *span)) {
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
                let m2 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(2, s), s);
                let cubic = third_of_product(triangular(&m_expr, s), m2, s);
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
        let changed = [i_var.as_str(), acc_var, j_var];
        if is_fixed(inner_lim, &changed) && is_fixed(delta_expr, &changed) {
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

/// `a * b / 3`, if 3 divides `a * b`, and so one of them. Unlike `a * b`, nothing in it is larger than
/// the result, so it overflows only if that does not fit.
fn third_of_product(a: Expr, b: Expr, s: Span) -> Expr {
    let three = || Expr::IntLit(3, s);
    let whole = bin(
        BinOp::Mul,
        bin(BinOp::Div, a.clone(), three(), s),
        b.clone(),
        s,
    );
    let rest = bin(
        BinOp::Mul,
        bin(BinOp::Mod, a, three(), s),
        bin(BinOp::Div, b, three(), s),
        s,
    );
    bin(BinOp::Add, whole, rest, s)
}

/// `0 + 1 + .. + (m - 1)`, for `m > 0`. It is `m / 2` times the odd one of `m - 1` and `m`, for the
/// same reason. Z3 can also prove it for a source with a contract.
fn triangular(m: &Expr, s: Span) -> Expr {
    let two = || Expr::IntLit(2, s);
    let last = bin(BinOp::Sub, m.clone(), Expr::IntLit(1, s), s);
    let odd = bin(BinOp::Add, last, bin(BinOp::Mod, m.clone(), two(), s), s);
    bin(BinOp::Mul, bin(BinOp::Div, m.clone(), two(), s), odd, s)
}

fn build_poly3_closed_form(
    acc_var: &str,
    i_var_opt: Option<&str>,
    limit_expr: &Expr,
    inclusive: bool,
    (a3, a2, a1, a0): Poly3,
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
        let tri = triangular(&m_expr, s);
        let sum_cubes = bin(BinOp::Mul, tri.clone(), tri, s);
        terms.push(if a3 == 1 {
            sum_cubes
        } else {
            bin(BinOp::Mul, Expr::IntLit(a3, s), sum_cubes, s)
        });
    }

    if a2 != 0 {
        let two_m_1 = bin(
            BinOp::Sub,
            bin(BinOp::Mul, Expr::IntLit(2, s), m_expr.clone(), s),
            Expr::IntLit(1, s),
            s,
        );
        let sum_sq = third_of_product(triangular(&m_expr, s), two_m_1, s);
        terms.push(if a2 == 1 {
            sum_sq
        } else {
            bin(BinOp::Mul, Expr::IntLit(a2, s), sum_sq, s)
        });
    }

    if a1 != 0 {
        let half = triangular(&m_expr, s);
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

/// The factors of `x^3`, `x^2`, `x` and `1`.
type Poly3 = (i128, i128, i128, i128);

/// The factors become `u64` literals in the generated program.
fn u64_factors((a3, a2, a1, a0): Poly3) -> Option<Poly3> {
    let fits = [a3, a2, a1, a0].iter().all(|a| u64::try_from(*a).is_ok());
    fits.then_some((a3, a2, a1, a0))
}

/// The polynomial of `x` that is `p` of `x + step`.
fn shifted((a3, a2, a1, a0): Poly3, step: i128) -> Option<Poly3> {
    u64_factors((
        a3,
        a2 + 3 * a3 * step,
        a1 + (2 * a2 + 3 * a3 * step) * step,
        a0 + (a1 + (a2 + a3 * step) * step) * step,
    ))
}

/// Whether `var` is 0 after `stmts`, which are in the same block as the loop.
fn starts_at_zero(var: &str, stmts: &[Stmt]) -> bool {
    for stmt in stmts.iter().rev() {
        if let Stmt::Let { name, value, .. } = stmt
            && name == var
        {
            return matches!(value, Expr::IntLit(0, _));
        }
        let mut changed = BTreeSet::new();
        collect_stmt_mutated_vars(stmt, &mut changed);
        if changed.contains(var) {
            return false;
        }
    }
    false
}

/// Whether `e` has the same value each time, and does nothing else, while a loop changes the
/// variables in `changed`. The closed form has copies of it.
fn is_fixed(e: &Expr, changed: &[&str]) -> bool {
    match e {
        Expr::IntLit(..) => true,
        Expr::Var(name, _) => !changed.contains(&name.as_str()),
        Expr::Binary { lhs, rhs, .. } => is_fixed(lhs, changed) && is_fixed(rhs, changed),
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => is_fixed(expr, changed),
        _ => false,
    }
}

/// Whether these are the same numbers, variables and operators, wherever they are in the source.
fn is_same(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::IntLit(a, _), Expr::IntLit(b, _)) => a == b,
        (Expr::Var(a, _), Expr::Var(b, _)) => a == b,
        (
            Expr::Binary { op, lhs, rhs, .. },
            Expr::Binary {
                op: op_b,
                lhs: lhs_b,
                rhs: rhs_b,
                ..
            },
        ) => op == op_b && is_same(lhs, lhs_b) && is_same(rhs, rhs_b),
        (
            Expr::FieldAccess { expr, field, .. },
            Expr::FieldAccess {
                expr: expr_b,
                field: field_b,
                ..
            },
        ) => field == field_b && is_same(expr, expr_b),
        _ => false,
    }
}

fn extract_poly3_accum_step(
    acc_stmt: &Stmt,
    inc_stmt: &Stmt,
    i_var: &str,
) -> Option<(String, Poly3, i128)> {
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
    Some((acc_var.clone(), match_poly3_in_var(value, i_var)?, step))
}

fn match_poly3_in_var(e: &Expr, var: &str) -> Option<Poly3> {
    let factors = match e {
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
    // Reject overflowing subexpressions even if a later term would cancel them.
    u64_factors(factors)
}
