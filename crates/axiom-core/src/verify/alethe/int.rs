//! Exact integers. cvc5 scales rows over u64 by 2^64, so products do not fit
//! in i128. A size limit turns runaway products into an error.
use std::cmp::Ordering;

const MAX_LIMBS: usize = 64;
const OVERFLOW: &str = "arithmetic overflow";

/// Sign and magnitude, least significant limb first. The magnitude has no
/// leading zero limbs and zero is not negative, so derived equality is exact.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Int {
    negative: bool,
    limbs: Vec<u32>,
}

impl Int {
    fn new(negative: bool, mut limbs: Vec<u32>) -> Result<Int, String> {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        if limbs.len() > MAX_LIMBS {
            return Err(OVERFLOW.into());
        }
        Ok(Int {
            negative: negative && !limbs.is_empty(),
            limbs,
        })
    }

    /// Decimal digits with an optional leading `-`.
    pub fn parse(token: &str) -> Result<Int, String> {
        let digits = token.strip_prefix('-').unwrap_or(token);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("unsupported integer literal {token}"));
        }
        let mut value = Int::default();
        for b in digits.bytes() {
            value = value
                .mul(&Int::from(10))?
                .add(&Int::from(i128::from(b - b'0')))?;
        }
        Int::new(digits.len() < token.len(), value.limbs)
    }

    pub(crate) fn to_i128(&self) -> Result<i128, String> {
        let mut value: i128 = 0;
        for limb in self.limbs.iter().rev() {
            let digit = i128::from(*limb);
            value = value
                .checked_mul(1 << 32)
                .and_then(|v| v.checked_add(digit))
                .ok_or(OVERFLOW)?;
        }
        Ok(if self.negative { -value } else { value })
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn add(&self, other: &Int) -> Result<Int, String> {
        if self.negative == other.negative {
            let (long, short) = if self.limbs.len() < other.limbs.len() {
                (other, self)
            } else {
                (self, other)
            };
            let mut limbs = Vec::with_capacity(long.limbs.len() + 1);
            let mut carry = 0;
            for (i, a) in long.limbs.iter().enumerate() {
                let b = short.limbs.get(i).copied().unwrap_or(0);
                let sum = u64::from(*a) + u64::from(b) + carry;
                limbs.push(sum as u32);
                carry = sum >> 32;
            }
            limbs.push(carry as u32);
            return Int::new(self.negative, limbs);
        }
        let (large, small) = match magnitude(&self.limbs, &other.limbs) {
            Ordering::Less => (other, self),
            _ => (self, other),
        };
        let mut limbs = Vec::with_capacity(large.limbs.len());
        let mut borrow = 0;
        for (i, a) in large.limbs.iter().enumerate() {
            let b = small.limbs.get(i).copied().unwrap_or(0);
            let difference = i64::from(*a) - i64::from(b) - borrow;
            limbs.push(difference as u32);
            borrow = i64::from(difference < 0);
        }
        Int::new(large.negative, limbs)
    }

    pub fn mul(&self, other: &Int) -> Result<Int, String> {
        let mut limbs = vec![0u32; self.limbs.len() + other.limbs.len()];
        for (i, a) in self.limbs.iter().enumerate() {
            let mut carry = 0;
            for (j, b) in other.limbs.iter().enumerate() {
                // At most (2^32-1)^2 + 2(2^32-1) = 2^64-1.
                let t = u64::from(*a) * u64::from(*b) + u64::from(limbs[i + j]) + carry;
                limbs[i + j] = t as u32;
                carry = t >> 32;
            }
            limbs[i + other.limbs.len()] = carry as u32;
        }
        Int::new(self.negative != other.negative, limbs)
    }
}

impl From<i128> for Int {
    fn from(value: i128) -> Int {
        let mut rest = value.unsigned_abs();
        let mut limbs = Vec::new();
        while rest != 0 {
            limbs.push(rest as u32);
            rest >>= 32;
        }
        Int {
            negative: value < 0,
            limbs,
        }
    }
}

fn magnitude(a: &[u32], b: &[u32]) -> Ordering {
    (a.len().cmp(&b.len())).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

impl Ord for Int {
    fn cmp(&self, other: &Int) -> Ordering {
        match (self.negative, other.negative) {
            (false, false) => magnitude(&self.limbs, &other.limbs),
            (true, true) => magnitude(&other.limbs, &self.limbs),
            (negative, _) if negative => Ordering::Less,
            _ => Ordering::Greater,
        }
    }
}

impl PartialOrd for Int {
    fn partial_cmp(&self, other: &Int) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_agree_with_i128_around_limb_boundaries() {
        let mut values = vec![0i128, 1, 2, 9, 10];
        for shift in [31, 32, 33, 62] {
            values.extend([(1 << shift) - 1, 1 << shift, (1 << shift) + 1]);
        }
        values.extend(values.clone().iter().map(|v| -v));
        for a in &values {
            let x = Int::from(*a);
            assert_eq!(Int::parse(&a.to_string()).unwrap(), x);
            assert_eq!(x.to_i128().unwrap(), *a);
            for b in &values {
                let y = Int::from(*b);
                assert_eq!(x.add(&y).unwrap(), Int::from(a + b), "{a} + {b}");
                assert_eq!(x.mul(&y).unwrap(), Int::from(a * b), "{a} * {b}");
                assert_eq!(x.cmp(&y), a.cmp(b), "{a} <=> {b}");
            }
        }
    }

    #[test]
    fn values_beyond_i128_stay_exact_and_the_size_is_bounded() {
        let word = Int::parse("18446744073709551616").unwrap();
        let square = word.mul(&word).unwrap();
        let expected = "340282366920938463463374607431768211456";
        assert_eq!(square, Int::parse(expected).unwrap());
        assert!(square.to_i128().is_err());
        assert!(square > word);
        let back = square.add(&square.mul(&Int::from(-1)).unwrap()).unwrap();
        assert!(back.is_zero() && !back.is_negative());
        let mut big = square;
        assert!((0..10).any(|_| match big.mul(&big) {
            Ok(next) => {
                big = next;
                false
            }
            Err(e) => e == OVERFLOW,
        }));
        for bad in ["", "-", "1/2", "1.0", "+1", "--1"] {
            assert!(Int::parse(bad).is_err(), "{bad}");
        }
    }
}
