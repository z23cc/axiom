use super::*;

impl LlvmCodegen {
    pub(super) fn push_cond_guards(&mut self, cond: &Expr, env: &BTreeMap<String, LocalSlot>) {
        match cond {
            Expr::Binary {
                op: BinOp::And,
                lhs,
                rhs,
                ..
            } => {
                self.push_cond_guards(lhs, env);
                self.push_cond_guards(rhs, env);
            }
            Expr::Binary {
                op: BinOp::Lt,
                lhs,
                rhs,
                ..
            } => {
                if let Expr::Var(a, _) = lhs.as_ref() {
                    if env.get(a).is_some_and(|s| s.ty == TypeExpr::U64) {
                        self.strictly_lt_max.insert(a.clone());
                        if let Expr::Var(b, _) = rhs.as_ref() {
                            if env.get(b).is_some_and(|s| s.ty == TypeExpr::U64) {
                                self.lt_pairs.push((a.clone(), b.clone()));
                                self.gt_zero_vars.insert(b.clone());
                            }
                        }
                    }
                }
            }
            Expr::Binary {
                op: BinOp::Gt,
                lhs,
                rhs,
                ..
            } => {
                if let Expr::Var(a, _) = lhs.as_ref() {
                    if env.get(a).is_some_and(|s| s.ty == TypeExpr::U64) {
                        if let Expr::IntLit(0, _) = rhs.as_ref() {
                            self.gt_zero_vars.insert(a.clone());
                        } else if let Expr::Var(b, _) = rhs.as_ref() {
                            if env.get(b).is_some_and(|s| s.ty == TypeExpr::U64) {
                                self.lt_pairs.push((b.clone(), a.clone()));
                                self.strictly_lt_max.insert(b.clone());
                                self.gt_zero_vars.insert(a.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn invalidate_var_guards(&mut self, name: &str) {
        self.lt_pairs.retain(|(a, b)| a != name && b != name);
        self.gt_zero_vars.remove(name);
        self.strictly_lt_max.remove(name);
    }

    pub(super) fn invalidate_block_mutations(&mut self, blk: &Block) {
        for s in &blk.stmts {
            match s {
                Stmt::Assign {
                    target: LValue::Var(v, _),
                    ..
                } => self.invalidate_var_guards(v),
                Stmt::If {
                    then_blk, else_blk, ..
                } => {
                    self.invalidate_block_mutations(then_blk);
                    if let Some(eb) = else_blk {
                        self.invalidate_block_mutations(eb);
                    }
                }
                Stmt::While { body, .. }
                | Stmt::ForRange { body, .. }
                | Stmt::ParFor { body, .. } => {
                    self.invalidate_block_mutations(body);
                }
                _ => {}
            }
        }
    }

    fn expr_upper_bound_u64(&self, e: &Expr) -> Option<u64> {
        match e {
            Expr::IntLit(v, _) if *v >= 0 && *v <= u64::MAX as i128 => Some(*v as u64),
            Expr::Binary {
                op: BinOp::BitAnd,
                lhs,
                rhs,
                ..
            } => {
                let lb = self.expr_upper_bound_u64(lhs);
                let rb = self.expr_upper_bound_u64(rhs);
                match (lb, rb) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    _ => None,
                }
            }
            Expr::Binary {
                op: BinOp::Shr,
                rhs,
                ..
            } => {
                if let Expr::IntLit(k, _) = rhs.as_ref() {
                    if (1..64).contains(k) {
                        return Some(u64::MAX >> (*k as u32));
                    }
                }
                None
            }
            Expr::Binary {
                op: BinOp::Mod,
                rhs,
                ..
            } => {
                if let Expr::IntLit(m, _) = rhs.as_ref() {
                    if *m > 0 && *m <= u64::MAX as i128 {
                        return Some((*m as u64) - 1);
                    }
                }
                None
            }
            Expr::Binary {
                op: BinOp::Div,
                rhs,
                ..
            } => {
                if let Expr::IntLit(d, _) = rhs.as_ref() {
                    if *d >= 2 && *d <= u64::MAX as i128 {
                        return Some(u64::MAX / (*d as u64));
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(super) fn expr_is_strictly_lt_u64_max(&self, e: &Expr) -> bool {
        if let Some(ub) = self.expr_upper_bound_u64(e) {
            if ub < u64::MAX {
                return true;
            }
        }
        // `lo + ((hi - lo) >> 1)` when `lo < hi` is strictly < hi <= u64::MAX!
        if let Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } = e
        {
            if self.is_midpoint_under_lt_guard(lhs, rhs) {
                return true;
            }
        }
        false
    }

    fn is_midpoint_under_lt_guard(&self, lhs: &Expr, rhs: &Expr) -> bool {
        if let (
            Expr::Var(lo, _),
            Expr::Binary {
                op: BinOp::Shr,
                lhs: diff,
                rhs: shift,
                ..
            },
        ) = (lhs, rhs)
        {
            if matches!(shift.as_ref(), Expr::IntLit(1, _)) {
                if let Expr::Binary {
                    op: BinOp::Sub,
                    lhs: hi_e,
                    rhs: lo_e,
                    ..
                } = diff.as_ref()
                {
                    if let (Expr::Var(hi, _), Expr::Var(lo2, _)) = (hi_e.as_ref(), lo_e.as_ref()) {
                        if lo == lo2 && self.lt_pairs.iter().any(|(a, b)| a == lo && b == hi) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    pub(super) fn binop_provably_no_overflow(&self, op: BinOp, lhs: &Expr, rhs: &Expr) -> bool {
        match op {
            BinOp::Add => {
                if self.is_midpoint_under_lt_guard(lhs, rhs) {
                    return true;
                }
                if matches!(rhs, Expr::IntLit(1, _)) {
                    if let Expr::Var(v, _) = lhs {
                        if self.strictly_lt_max.contains(v)
                            || self.lt_pairs.iter().any(|(a, _)| a == v)
                        {
                            return true;
                        }
                    }
                }
                if let (Some(a), Some(b)) = (
                    self.expr_upper_bound_u64(lhs),
                    self.expr_upper_bound_u64(rhs),
                ) {
                    return a.checked_add(b).is_some();
                }
                false
            }
            BinOp::Sub => {
                if let (Expr::Var(hi, _), Expr::Var(lo, _)) = (lhs, rhs) {
                    if self.lt_pairs.iter().any(|(a, b)| a == lo && b == hi) {
                        return true;
                    }
                }
                if matches!(rhs, Expr::IntLit(1, _)) {
                    if let Expr::Var(v, _) = lhs {
                        if self.gt_zero_vars.contains(v) {
                            return true;
                        }
                    }
                }
                if let (Expr::IntLit(a, _), Expr::IntLit(b, _)) = (lhs, rhs) {
                    return *a >= *b && *b >= 0;
                }
                false
            }
            BinOp::Mul => {
                if let (Some(a), Some(b)) = (
                    self.expr_upper_bound_u64(lhs),
                    self.expr_upper_bound_u64(rhs),
                ) {
                    return a.checked_mul(b).is_some();
                }
                false
            }
            _ => false,
        }
    }
}
