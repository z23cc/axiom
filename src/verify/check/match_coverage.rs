use super::*;

// Closed intervals. Both machine integer domains fit in i128 with room for
// the predecessor and successor of either endpoint.
type Interval = (i128, i128);

pub(super) fn scalar(ty: &TypeExpr) -> Option<Interval> {
    match ty {
        TypeExpr::Bool => Some((0, 1)),
        TypeExpr::U64 => Some((0, u64::MAX.into())),
        TypeExpr::I64 => Some((i64::MIN.into(), i64::MAX.into())),
        _ => None,
    }
}

fn literal(e: &Expr) -> Option<i128> {
    match e {
        Expr::IntLit(n, _) => Some(*n),
        Expr::BoolLit(b, _) => Some((*b).into()),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => literal(expr)?.checked_neg(),
        _ => None,
    }
}

// Walk only conjunctive facts implied by taking this edge. Return whether
// they describe the entire predicate (needed for bounded alias errors).
fn facts(e: &Expr, truth: bool, apply: &mut impl FnMut(&str, BinOp, i128) -> bool) -> bool {
    use BinOp::*;
    match e {
        Expr::Var(name, _) => apply(name, Eq, truth.into()),
        Expr::Unary {
            op: UnaryOp::Not,
            expr,
            ..
        } => facts(expr, !truth, apply),
        Expr::Binary { op, lhs, rhs, .. } => {
            if (*op == And && truth) || (*op == Or && !truth) {
                return facts(lhs, truth, apply) & facts(rhs, truth, apply);
            }
            let (name, op, value) = match (&**lhs, &**rhs) {
                (Expr::Var(n, _), v) => (n, *op, v),
                (v, Expr::Var(n, _)) => (
                    n,
                    match op {
                        Lt => Gt,
                        Le => Ge,
                        Gt => Lt,
                        Ge => Le,
                        other => *other,
                    },
                    v,
                ),
                _ => return false,
            };
            let Some(n) = literal(value) else {
                return false;
            };
            let op = if truth {
                op
            } else {
                match op {
                    Eq => Ne,
                    Ne => Eq,
                    Lt => Ge,
                    Le => Gt,
                    Gt => Le,
                    Ge => Lt,
                    _ => return false,
                }
            };
            apply(name, op, n)
        }
        _ => false,
    }
}

fn narrow((lo, hi): &mut Interval, op: BinOp, n: i128) -> bool {
    use BinOp::*;
    if lo > hi {
        return true;
    }
    match op {
        Eq => {
            *lo = (*lo).max(n);
            *hi = (*hi).min(n);
        }
        Ne if n == *lo => *lo += 1,
        Ne if n == *hi => *hi -= 1,
        Lt => *hi = (*hi).min(n.saturating_sub(1)),
        Le => *hi = (*hi).min(n),
        Gt => *lo = (*lo).max(n.saturating_add(1)),
        Ge => *lo = (*lo).max(n),
        _ => return false,
    }
    true
}

struct Domain<'a> {
    ty: &'a TypeExpr,
    variants: Option<&'a TypestateDef>,
    bounds: Interval,
}

impl Domain<'_> {
    fn pattern(&self, pat: &Pattern) -> Option<Interval> {
        let point = match pat {
            Pattern::Wildcard | Pattern::Bind(_) => return Some(self.bounds),
            Pattern::Bool(b) if *self.ty == TypeExpr::Bool => i128::from(*b),
            Pattern::Variant { variant, .. } => {
                self.variants?
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)? as i128
            }
            Pattern::Int(n) if matches!(self.ty, TypeExpr::I64 | TypeExpr::U64) => *n,
            Pattern::Range {
                start,
                end,
                inclusive,
            } if matches!(self.ty, TypeExpr::I64 | TypeExpr::U64) => {
                let last = end.checked_sub(i128::from(!inclusive))?;
                return (*start <= last).then_some((*start, last));
            }
            _ => return None,
        };
        Some((point, point))
    }

    fn missing(&self, gaps: &[Interval]) -> String {
        if let Some(def) = self.variants {
            let names = gaps
                .iter()
                .flat_map(|&(l, h)| l..=h)
                .map(|i| format!("{}.{}", def.name, def.variants[i as usize].name))
                .collect::<Vec<_>>();
            return format!("missing variants [{}]", names.join(", "));
        }
        let (lo, hi) = gaps[0];
        let witness = match self.ty {
            TypeExpr::Bool => (lo != 0).to_string(),
            _ if lo == hi => lo.to_string(),
            _ => format!("{lo}..={hi}"),
        };
        format!("uncovered value or interval {witness}")
    }
}

fn subtract(gaps: &mut Vec<Interval>, (lo, hi): Interval) -> i128 {
    let mut removed = 0;
    let mut split = None;
    gaps.retain_mut(|(a, b)| {
        if *b < lo || *a > hi {
            return true;
        }
        removed += (*b).min(hi) - (*a).max(lo) + 1;
        if *a < lo {
            if *b > hi {
                split = Some((hi + 1, *b));
            }
            *b = lo - 1;
        } else if *b > hi {
            *a = hi + 1;
        } else {
            return false;
        }
        true
    });
    if let Some(right) = split {
        let i = gaps.partition_point(|g| g.0 < right.0);
        gaps.insert(i, right);
    }
    removed
}

impl Checker<'_> {
    pub(super) fn refine_match_bounds(
        &self,
        env: &mut BTreeMap<String, VarInfo>,
        cond: &Expr,
        truth: bool,
    ) {
        facts(cond, truth, &mut |name, op, n| {
            let Some(v) = env.get_mut(name) else {
                return false;
            };
            if v.mutable || v.guessed {
                return false;
            }
            let Some(bounds) = scalar(self.resolve_alias(&v.ty)) else {
                return false;
            };
            narrow(v.match_bounds.get_or_insert(bounds), op, n)
        });
    }

    pub(super) fn check_match_coverage(
        &mut self,
        expr: &Expr,
        ty: &TypeExpr,
        arms: &[MatchArm],
        f: &FnDef,
        span: Span,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let resolved = self.resolve_alias(ty);
        let variants = match resolved {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => {
                self.typestates.get(name).filter(|d| !d.is_linear)
            }
            _ => None,
        };
        let mut exact = true;
        let mut bounds = if let Some(def) = variants {
            (0, def.variants.len() as i128 - 1)
        } else if let Some(mut bounds) = scalar(resolved) {
            if Self::is_guess(expr, env) {
                return;
            }
            let mut base = ty;
            while let TypeExpr::Named(name) = base {
                let alias = &self.type_aliases[name];
                exact &= facts(&alias.predicate, true, &mut |name, op, n| {
                    name == "self" && narrow(&mut bounds, op, n)
                });
                base = &alias.base_ty;
            }
            if let Expr::Var(name, _) = expr {
                if let Some((lo, hi)) = env.get(name).and_then(|v| v.match_bounds) {
                    bounds = (bounds.0.max(lo), bounds.1.min(hi));
                }
            }
            bounds
        } else {
            return;
        };
        if let Some(n) = literal(expr) {
            bounds = (bounds.0.max(n), bounds.1.min(n));
        }
        if bounds.0 > bounds.1 {
            return;
        }
        let domain = Domain {
            ty: resolved,
            variants,
            bounds,
        };
        let mut gaps = vec![bounds];
        let mut warnings = Vec::new();
        for arm in arms {
            // Alternatives compete even inside a guarded arm. Restore the
            // incoming gaps for the guard's false edge.
            let saved = arm.guard.as_ref().map(|_| gaps.clone());
            let pats = match &arm.pattern {
                Pattern::Or(ps) => ps.as_slice(),
                p => std::slice::from_ref(p),
            };
            for pat in pats {
                let Some((a, b)) = domain.pattern(pat) else {
                    continue;
                };
                let (lo, hi) = (a.max(bounds.0), b.min(bounds.1));
                let count = if lo <= hi {
                    subtract(&mut gaps, (lo, hi))
                } else {
                    0
                };
                if count == 0 {
                    warnings.push((
                        arm.span,
                        "MATCH_UNREACHABLE",
                        "pattern is outside the domain or already covered",
                    ));
                } else if count < hi - lo + 1 && matches!(pat, Pattern::Range { .. }) {
                    warnings.push((
                        arm.span,
                        "MATCH_OVERLAP",
                        "range overlaps an earlier pattern",
                    ));
                }
            }
            if let Some(saved) = saved {
                gaps = saved;
            }
        }
        let missing = (!gaps.is_empty()).then(|| domain.missing(&gaps));
        // Only a direct parameter match at entry is known to have no
        // preceding control flow. Let SMT handle other scalar cases.
        let direct = matches!(expr, Expr::Var(n, _) if f.params.iter().any(|p| &p.name == n))
            && f.requires.is_empty()
            && f.body.stmts.is_empty()
            && matches!(f.body.tail.as_deref(), Some(Expr::Match { scrutinee, .. }) if std::ptr::eq(&**scrutinee, expr));
        let error = variants.is_some()
            || (exact
                && direct
                && (ty != resolved || *resolved == TypeExpr::Bool)
                && arms.iter().all(|a| a.guard.is_none()));
        for (at, code, message) in warnings {
            self.match_warning(f, at, code, message.into());
        }
        if let Some(missing) = missing {
            let msg = format!("non-exhaustive match on {}: {missing}", ty.display());
            if error {
                self.error(
                    "MATCH_NON_EXHAUSTIVE",
                    &f.name,
                    span,
                    msg,
                    vec!["add missing patterns or a `_ => ...` wildcard".into()],
                );
            } else {
                self.match_warning(f, span, "MATCH_NON_EXHAUSTIVE", msg);
            }
        }
    }

    fn match_warning(&mut self, f: &FnDef, span: Span, code: &str, message: String) {
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            severity: "WARNING".into(),
            symbol: f.name.clone(),
            line: span.line,
            col: span.col,
            message,
            suggestions: vec![],
            quick_fix: None,
            auto_patches: vec![],
        });
    }
}
