//! Exact discrete antiderivatives for small sums of products in one index.
use crate::ast::{BinOp, Expr};

// Coefficients are ordered from constant to quadratic. Never truncate a
// nonzero higher power, even when it occurs inside a larger expression.
fn coefficients(term: &Expr, index: &str, remaining: &mut usize) -> Option<[i128; 3]> {
    *remaining = remaining.checked_sub(1)?;
    match term {
        Expr::IntLit(n, _) => Some([i128::from(u64::try_from(*n).ok()?), 0, 0]),
        Expr::Var(v, _) if v == index => Some([0, 1, 0]),
        Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let mut sum = coefficients(lhs, index, remaining)?;
            for (slot, b) in sum.iter_mut().zip(coefficients(rhs, index, remaining)?) {
                *slot = slot.checked_add(b)?;
            }
            Some(sum)
        }
        Expr::Binary {
            op: BinOp::Mul,
            lhs,
            rhs,
            ..
        } => {
            let left = coefficients(lhs, index, remaining)?;
            let right = coefficients(rhs, index, remaining)?;
            let mut product = [0i128; 3];
            for (i, a) in left.into_iter().enumerate() {
                for (j, &b) in right.iter().enumerate() {
                    if a != 0 && b != 0 {
                        let slot = product.get_mut(i + j)?;
                        *slot = slot.checked_add(a.checked_mul(b)?)?;
                    }
                }
            }
            Some(product)
        }
        _ => None,
    }
}

pub(super) fn relation(term: &Expr, index: &str, acc: &str, seed: &str) -> Option<String> {
    let mut remaining = 64;
    let [c, b, a] = coefficients(term, index, &mut remaining)?;
    if a == 0 && b == 0 {
        return None; // Constant increments already have affine candidates.
    }

    // Solve F(i+1)-F(i) = 6*(a*i² + b*i + c), F(0)=0, starting at
    // the highest power. The only possible denominator factors are 2 and 3.
    let cubic = a.checked_mul(2)?;
    let square = b.checked_sub(a)?.checked_mul(3)?;
    let linear = c.checked_mul(6)?.checked_sub(cubic)?.checked_sub(square)?;
    let mut terms = [linear, square, cubic];
    let mut denominator = 6;
    for factor in [2, 3] {
        if terms.iter().all(|n| n % factor == 0) {
            terms = terms.map(|n| n / factor);
            denominator /= factor;
        }
    }

    // Subtract the seed before scaling. Keep each monomial nonnegative
    // and let the caller verify that the emitted arithmetic fits at runtime.
    let mut left = if seed == "0" {
        format!("({acc})")
    } else {
        format!("(({acc}) - ({seed}))")
    };
    if denominator != 1 {
        left = format!("{denominator} * {left}");
    }
    let mut right = Vec::new();
    for (power, n) in terms.into_iter().enumerate().rev() {
        if n == 0 {
            continue;
        }
        let magnitude = u64::try_from(n.unsigned_abs()).ok()?;
        let mut monomial = vec![index; power + 1].join(" * ");
        if magnitude != 1 {
            monomial = format!("{magnitude} * {monomial}");
        }
        if n < 0 {
            left.push_str(" + ");
            left.push_str(&monomial);
        } else {
            right.push(monomial);
        }
    }
    Some(format!("{left} == {}", right.join(" + ")))
}

#[cfg(test)]
mod tests {
    use super::relation;
    use crate::parser::parse_expr_str;

    #[test]
    fn linear_terms_preserve_the_partial_row_expression() {
        for (term, expected) in [
            ("i * 1", "2 * (a - j * 3 - base) + i == i * i"),
            ("(i + 1) * 3", "2 * (a - j * 3 - base) == 3 * i * i + 3 * i"),
            ("(2 * i + 3) * 2", "(a - j * 3 - base) == 2 * i * i + 4 * i"),
        ] {
            let e = parse_expr_str(term).unwrap();
            let text = relation(&e, "i", "(a - j * 3)", "base").unwrap();
            let actual = parse_expr_str(&text).unwrap();
            assert!(crate::fmt::same_meaning(
                &actual,
                &parse_expr_str(expected).unwrap()
            ));
        }
    }

    #[test]
    fn bound_the_expansion_and_reduce_before_converting_to_u64() {
        for (count, expected) in [(32, true), (33, false)] {
            let term = parse_expr_str(&vec!["i"; count].join(" + ")).unwrap();
            assert_eq!(relation(&term, "i", "sum", "0").is_some(), expected);
        }
        // u64::MAX is divisible by three, so all three reduced coefficients fit.
        let term = parse_expr_str("18446744073709551615 * i * i").unwrap();
        let text = relation(&term, "i", "sum", "0").unwrap();
        parse_expr_str(&text).unwrap();
    }

    #[test]
    fn reject_unsupported_degree_operations_and_unrepresentable_coefficients() {
        for term in [
            "i * i * i",
            "i * j",
            "i +% 1",
            "i / 2",
            "i - 1",
            "18446744073709551615 * 18446744073709551615 * i",
            "18446744073709551613 * i * i",
        ] {
            let e = parse_expr_str(term).unwrap();
            assert!(relation(&e, "i", "sum", "0").is_none(), "{term}");
        }
    }
}
