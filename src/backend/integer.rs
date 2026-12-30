//! Faults are cold relocations. Cached functions contain only symbolic
//! targets, never an address from another JIT process.
use crate::ast::BinOp;

/// What compiled code gives to `axiom_fault` in the runtime, which knows the same numbers. A table
/// operation has 4 and 5.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum Fault {
    Overflow = 1,
    Underflow = 2,
    Zero = 3,
    /// `assert`, and a condition on the arguments of a call.
    Assertion = 6,
    /// The statement `fail`.
    Declared = 7,
    Index = 8,
}

impl Fault {
    pub const ALL: [Self; 6] = [
        Self::Overflow,
        Self::Underflow,
        Self::Zero,
        Self::Assertion,
        Self::Declared,
        Self::Index,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Overflow => "!overflow",
            Self::Underflow => "!underflow",
            Self::Zero => "!divzero",
            Self::Assertion => "!assert",
            Self::Declared => "!fail",
            Self::Index => "!index",
        }
    }
    /// For a program without the runtime.
    pub fn message(self) -> &'static [u8] {
        match self {
            Self::Overflow => b"arithmetic overflow\n",
            Self::Underflow => b"arithmetic underflow\n",
            Self::Zero => b"division by zero\n",
            Self::Assertion => b"assertion failed\n",
            Self::Declared => b"declared failure\n",
            Self::Index => b"Vec index out of bounds\n",
        }
    }
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Overflow | Self::Underflow | Self::Zero => 101,
            Self::Assertion | Self::Declared | Self::Index => 102,
        }
    }
}

/// Only an established range proof or a nonzero constant can remove a guard.
/// x86 IDIV also needs a special case for MIN / -1 even when zero is excluded.
pub(crate) fn needs_check(op: BinOp, proven: bool, rhs: Option<i128>) -> bool {
    !proven
        && match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => true,
            BinOp::Div | BinOp::Mod => rhs.is_none_or(|v| v as u64 == 0),
            _ => false,
        }
}

#[cfg(test)]
mod rules;
