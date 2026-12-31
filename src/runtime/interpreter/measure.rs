//! Loop measures count in SMT integers. Keep their values out of the program's
//! storage, where an integer always occupies one machine word.
use super::*;
use num_bigint::{BigInt, Sign};
use num_integer::Integer;

type Env = BTreeMap<String, Value>;

pub(super) enum Measure {
    Int { n: BigInt, signed: bool },
    Other(Value),
}

fn low_word(n: &BigInt) -> u64 {
    let magnitude = n.iter_u64_digits().next().unwrap_or(0);
    if n.sign() == Sign::Minus {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

impl From<Value> for Measure {
    fn from(value: Value) -> Self {
        match value {
            Value::U64(n) => Self::Int {
                n: n.into(),
                signed: false,
            },
            Value::I64(n) => Self::Int {
                n: n.into(),
                signed: true,
            },
            other => Self::Other(other),
        }
    }
}

impl Measure {
    pub(super) fn negative(&self) -> bool {
        match self {
            Self::Int { n, .. } => n.sign() == Sign::Minus,
            Self::Other(v) => v.as_f64() < Some(0.0),
        }
    }

    pub(super) fn below(&self, before: &Self) -> bool {
        match (self, before) {
            (Self::Int { n, .. }, Self::Int { n: prev, .. }) => n < prev,
            (Self::Other(v), Self::Other(prev)) => v.as_f64() < prev.as_f64(),
            _ => false,
        }
    }

    // An operand of a call, index or other machine operation must fit its type.
    pub(super) fn into_value(self) -> Result<Value, RuntimeFault> {
        match self {
            Self::Int { n, signed: true } => i64::try_from(n).map(Value::I64),
            Self::Int { n, signed: false } => u64::try_from(n).map(Value::U64),
            Self::Other(v) => return Ok(v),
        }
        .map_err(|_| {
            RuntimeFault::NotSimulated("machine representation for a value in `decreases`")
        })
    }
}

impl Interpreter<'_> {
    pub(super) fn eval_measure(&mut self, expr: &Expr, env: &Env) -> Result<Measure, RuntimeFault> {
        let outer = std::mem::replace(&mut self.in_measure, true);
        let counting = self.world.stop_counting();
        let result = self.measure_expr(expr, &mut env.clone());
        self.world.count_again(counting);
        self.in_measure = outer;
        match result {
            Err(RuntimeFault::ReturnFromExpr(v)) => Ok((*v).into()),
            Err(fault) if !fault.is_inconclusive() => Err(RuntimeFault::NotSimulated(
                "value for a `decreases` that has a fault",
            )),
            other => other,
        }
    }

    fn measure_expr(&mut self, expr: &Expr, env: &mut Env) -> Result<Measure, RuntimeFault> {
        match expr {
            Expr::Binary { op, lhs, rhs, .. } if !matches!(op, BinOp::And | BinOp::Or) => {
                self.tick()?;
                self.measure_binary(*op, lhs, rhs, expr, env)
            }
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
                ..
            } => {
                self.tick()?;
                match self.measure_expr(expr, env)? {
                    Measure::Int { n, signed } => {
                        let n = if signed {
                            n
                        } else {
                            BigInt::from(low_word(&n) as i64)
                        };
                        Ok(Measure::Int {
                            n: -n,
                            signed: true,
                        })
                    }
                    Measure::Other(Value::F64(f)) => Ok(Value::F64(-f).into()),
                    _ => Err(RuntimeFault::NotSimulated("a nonnumeric negation")),
                }
            }
            Expr::Old(inner, _) => {
                self.tick()?;
                match self.on_entry.clone() {
                    Some(entry) => {
                        self.at_entry(&entry, env, |vm, env| vm.measure_expr(inner, env))
                    }
                    None => self.measure_expr(inner, env),
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } if then_blk.stmts.is_empty() && else_blk.stmts.is_empty() => {
                self.tick()?;
                let taken = self.eval_expr(cond, env)?.as_bool() == Some(true);
                self.observe_condition(cond, taken);
                let (branch, other) = if taken {
                    (then_blk, else_blk)
                } else {
                    (else_blk, then_blk)
                };
                let Some(tail) = &branch.tail else {
                    return Ok(Value::Unit.into());
                };
                let value = self.measure_expr(tail, env)?;
                if let Measure::Int { n, signed: false } = &value {
                    let word = Value::U64(low_word(n));
                    if let Value::I64(i) = self.join_if(word, other, env) {
                        return Ok(Value::I64(i).into());
                    }
                }
                Ok(value)
            }
            // Let the regular interpreter charge for leaves, including calls and indexing.
            _ => self.eval_expr(expr, env).map(Measure::from),
        }
    }

    pub(super) fn measure_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        expr: &Expr,
        env: &mut Env,
    ) -> Result<Measure, RuntimeFault> {
        let l = self.measure_expr(lhs, env)?;
        let r = self.measure_expr(rhs, env)?;
        let (a, b, signed) = match (l, r) {
            (
                Measure::Int { mut n, signed: ls },
                Measure::Int {
                    n: mut m,
                    signed: rs,
                },
            ) => {
                // As in SymVal::same_int_ty, only the unsigned side is converted.
                if ls && !rs {
                    m = BigInt::from(low_word(&m) as i64);
                } else if rs && !ls {
                    n = BigInt::from(low_word(&n) as i64);
                }
                (n, m, ls || rs)
            }
            (l, r) => {
                return self
                    .apply_binary(op, l.into_value()?, r.into_value()?, expr)
                    .map(Measure::from)
            }
        };

        // The expression tick covers one word. Charge wider operations before
        // allocating their result, including the cross product of the limbs.
        let words = |n: &BigInt| (n.bits() as usize).div_ceil(64).max(1);
        let cost = match op {
            BinOp::Mul | BinOp::Div | BinOp::Mod => words(&a).saturating_mul(words(&b)),
            _ => words(&a).max(words(&b)),
        };
        self.spend(cost - 1)?;
        let n = match op {
            BinOp::Add => a + b,
            BinOp::Sub => a - b,
            BinOp::Mul => a * b,
            BinOp::Div | BinOp::Mod => {
                if b.sign() == Sign::NoSign {
                    return Err(RuntimeFault::DivByZero(fmt::format_expr(expr)));
                }
                let (mut q, mut r) = a.div_rem(&b);
                // SMT div/mod have a nonnegative remainder. Signed Axiom
                // division instead truncates toward zero.
                if !signed && r.sign() == Sign::Minus {
                    if b.sign() == Sign::Minus {
                        q += 1;
                        r -= b;
                    } else {
                        q -= 1;
                        r += b;
                    }
                }
                if op == BinOp::Div {
                    q
                } else {
                    r
                }
            }
            BinOp::Eq => return Ok(Value::Bool(a == b).into()),
            BinOp::Ne => return Ok(Value::Bool(a != b).into()),
            BinOp::Lt => return Ok(Value::Bool(a < b).into()),
            BinOp::Le => return Ok(Value::Bool(a <= b).into()),
            BinOp::Gt => return Ok(Value::Bool(a > b).into()),
            BinOp::Ge => return Ok(Value::Bool(a >= b).into()),
            // A constant right shift is SMT integer division by a power of two.
            BinOp::Shr if matches!(rhs, Expr::IntLit(..)) => a >> (low_word(&b) & 63),
            _ => {
                let word = |n: &BigInt| {
                    if signed {
                        Value::I64(low_word(n) as i64)
                    } else {
                        Value::U64(low_word(n))
                    }
                };
                return self
                    .apply_binary(op, word(&a), word(&b), expr)
                    .map(Measure::from);
            }
        };
        Ok(Measure::Int { n, signed })
    }
}
