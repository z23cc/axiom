//! Preconditions of partial builtins, on arguments that have already been evaluated.
//! A request too large to represent fails independently of available memory.
use super::eval::text_method;
use super::*;
use crate::opt::shorthand::{Demand, demand};
use crate::verify::expr_ty::{packet_words, vec_elem_ty};

impl SmtBuilder<'_> {
    pub(super) fn require_builtin(
        &mut self,
        root: &str,
        receiver: Option<&SymVal>,
        method: &str,
        values: &[SymVal],
        state: &mut SymState,
    ) -> Option<()> {
        let ty = receiver.map(SymVal::ty);
        let owner = match &ty {
            Some(TypeExpr::Named(name)) => name.as_str(),
            Some(_) => return Some(()),
            None if self.tables.contains_key(root) => builtins::TABLE,
            None => root,
        };
        let module = receiver.is_none() && owner != builtins::TABLE;
        let Some(op) = builtins::lookup(owner, method, module) else {
            return Some(());
        };
        let word = |i: usize| values.get(i)?.clone().into_u64().smt_expr();
        let label = format!("{}.{method}", op.display_owner());
        let max = i64::MAX;
        let (count, limit) = match (op.owner, method) {
            ("Rand", "range") => {
                let (lo, hi) = (word(0)?, word(1)?);
                self.require(
                    format!("{label} requires a nonempty range"),
                    "empty_random_range".into(),
                    format!("(< {lo} {hi})"),
                    vec!["ensure the lower bound is less than the upper bound".into()],
                    state,
                );
                return Some(());
            }
            ("Str", _) => match demand(method) {
                None => return Some(()),
                Some(Demand::Pattern(nth)) => {
                    let pattern = values.get(nth)?;
                    let len = text_method("len", &[pattern], state);
                    let Some(len) = len.and_then(|len| len.smt_expr()) else {
                        self.unsupported_reason = Some(format!(
                            "a proof does not know whether `{method}` looks for a text that is not empty"
                        ));
                        return None;
                    };
                    if len.parse::<u64>().is_ok_and(|len| len > 0) {
                        return Some(());
                    }
                    self.require(
                        format!("`{method}` needs a text that is not empty"),
                        "empty_pattern".into(),
                        format!("(> {len} 0)"),
                        vec!["ensure the text to look for is not empty".into()],
                        state,
                    );
                    return Some(());
                }
                Some(Demand::Byte(nth)) => {
                    let byte = word(nth)?;
                    if byte.parse::<u64>().is_ok_and(|byte| byte <= 255) {
                        return Some(());
                    }
                    self.require(
                        format!("`{method}` needs a byte"),
                        "byte_range".into(),
                        format!("(<= {byte} 255)"),
                        vec!["ensure the value is at most 255".into()],
                        state,
                    );
                    return Some(());
                }
            },
            (builtins::TABLE, "reserve") => (word(0)?, max / 8),
            (builtins::TABLE, "fill_seq") => {
                let old = self.table_len(root, state)?.smt_expr()?;
                (format!("(+ {old} {})", word(0)?), max / 8)
            }
            ("Tensor", "zeros" | "fill" | "arange") => {
                // The largest native alignment is a 16 KiB Metal page.
                (format!("(* {} {})", word(0)?, word(1)?), (max & !16383) / 4)
            }
            ("Tensor", "matmul" | "matmul_q4" | "linear_backward_w" | "quantize_q4") => {
                self.unsupported_reason = Some(format!(
                    "a proof does not track the dimensions needed to bound {label} storage"
                ));
                return None;
            }
            _ if method == "reserve"
                || method.starts_with("with_capacity")
                || method.starts_with("zeroed") =>
            {
                let storage = if module { op.result(owner) } else { ty? };
                let TypeExpr::Named(name) = storage else {
                    return None;
                };
                // Byte vectors and string buffers reserve a trailing zero.
                let limit = match name.as_str() {
                    "StrBuf" | "Vec<u8>" => max - 1,
                    "Vec<f32>" => max / 4,
                    _ if crate::verify::check::parse_map_kv_tys(&name).is_some() => max / 16,
                    _ => {
                        let elem = vec_elem_ty(&name)?;
                        let words = packet_words(
                            self.types.resolve(&elem),
                            &|name| self.structs.get(name),
                            &|name| self.typestates.get(name),
                        )
                        .unwrap_or(1)
                        .max(1);
                        max / 8 / i64::try_from(words).ok()?
                    }
                };
                (word(0)?, limit)
            }
            _ => return Some(()),
        };
        self.require(
            format!("capacity safety: {label}"),
            "capacity_overflow".into(),
            format!("(<= {count} {limit})"),
            vec![format!("limit the requested size to {limit}")],
            state,
        );
        Some(())
    }

    /// Each partial sum increases after the negative prefix. Its minimum and
    /// maximum must both fit, even when the final sum alone would fit.
    pub(super) fn range_sum(
        &mut self,
        first: SymVal,
        end: SymVal,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let (first, end) = SymVal::same_int_ty(first, end);
        let (a, b) = (first.smt_expr()?, end.smt_expr()?);
        let sum_to = |stop: &str| {
            format!("(ite (< {a} {stop}) (div (* (- {stop} {a}) (- (+ {a} {stop}) 1)) 2) 0)")
        };
        let total = self.symbols.short("Int", sum_to(&b));
        let safe = if first.ty() == TypeExpr::I64 {
            let prefix = sum_to(&format!("(ite (< {b} 0) {b} 0)"));
            format!("(and (>= {prefix} {I64_MIN_STR}) (<= {total} {I64_MAX_STR}))")
        } else {
            u64_domain(&total)
        };
        self.require(
            "overflow safety: Range.sum".into(),
            "overflow on range sum".into(),
            safe,
            vec!["bound the partial sums of the range".into()],
            state,
        );
        Some(SymVal::Int(total, first.ty()))
    }
}
