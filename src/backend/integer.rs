//! Faults are cold relocations. Cached functions contain only symbolic
//! targets, never an address from another JIT process.
use crate::ast::BinOp;

/// What compiled code gives to `axiom_fault` in the runtime, which knows the same numbers. A table
/// that cannot grow has 5, and a `JsonDoc` that is gone has 9.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Fault {
    Overflow = 1,
    Underflow = 2,
    Zero = 3,
    /// A key that the table does not have.
    Row = 4,
    /// `assert`, and a condition on the arguments of a call.
    Assertion = 6,
    /// The statement `fail`.
    Declared = 7,
    /// An element that a `Vec` or a `Map` does not have.
    Index = 8,
    /// A byte that a `str` does not have.
    Byte = 10,
    /// Calls that are too deep for the stack. No code jumps there: a signal does.
    Depth = 11,
}

impl Fault {
    pub const ALL: [Self; 9] = [
        Self::Overflow,
        Self::Underflow,
        Self::Zero,
        Self::Row,
        Self::Assertion,
        Self::Declared,
        Self::Index,
        Self::Byte,
        Self::Depth,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Overflow => "!overflow",
            Self::Underflow => "!underflow",
            Self::Zero => "!divzero",
            Self::Row => "!row",
            Self::Assertion => "!assert",
            Self::Declared => "!fail",
            Self::Index => "!index",
            Self::Byte => "!byte",
            Self::Depth => "!depth",
        }
    }
    /// For a program without the runtime.
    pub fn message(self) -> &'static [u8] {
        match self {
            Self::Overflow => b"arithmetic overflow\n",
            Self::Underflow => b"arithmetic underflow\n",
            Self::Zero => b"division by zero\n",
            Self::Row => b"table index out of bounds\n",
            Self::Assertion => b"assertion failed\n",
            Self::Declared => b"declared failure\n",
            Self::Index => b"Vec index out of bounds, or the key is not in the map\n",
            Self::Byte => b"str index out of bounds\n",
            Self::Depth => b"the calls are too deep for the stack\n",
        }
    }
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Overflow | Self::Underflow | Self::Zero | Self::Row => 101,
            Self::Assertion | Self::Declared | Self::Index | Self::Byte | Self::Depth => 102,
        }
    }
}

/// The range analysis gives an operation that cannot overflow as a wrapping one.
/// x86 IDIV also needs a special case for MIN / -1 even when zero is excluded.
pub(crate) fn needs_check(op: BinOp, rhs: Option<i128>) -> bool {
    match op {
        BinOp::Add | BinOp::Sub | BinOp::Mul => true,
        BinOp::Div | BinOp::Mod => rhs.is_none_or(|v| v as u64 == 0),
        _ => false,
    }
}

#[cfg(test)]
mod rules;

/// Unsigned invariant division for a non-power-of-two divisor.
/// The quotient is mulhi(n, multiplier) shifted right by shift, with
/// an optional half-difference correction for a 65-bit reciprocal.
pub(super) struct Reciprocal {
    pub multiplier: u64,
    pub shift: u32,
    pub correct: bool,
}

impl Reciprocal {
    pub fn new(divisor: u64) -> Self {
        debug_assert!(divisor > 1 && !divisor.is_power_of_two());
        let shift = divisor.ilog2();
        let scale = 1u128 << (64 + shift);
        let d = u128::from(divisor);
        let q = scale / d;
        let r = scale % d;
        // Rounding up is exact for every 64-bit numerator if the error
        // is below 2^shift. Otherwise double the scale for one extra bit.
        let correct = d - r >= 1 << shift;
        let multiplier = if correct {
            2 * q + u128::from(2 * r >= d) + 1
        } else {
            q + 1
        };
        Self {
            multiplier: multiplier as u64,
            shift,
            correct,
        }
    }
}
