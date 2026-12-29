//! Integer faults are cold relocations. Cached functions contain only symbolic
//! targets, never an address from another JIT process.
use crate::ast::BinOp;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum Fault {
    Overflow = 1,
    Underflow = 2,
    Zero = 3,
}

impl Fault {
    pub const ALL: [Self; 3] = [Self::Overflow, Self::Underflow, Self::Zero];
    pub fn label(self) -> &'static str {
        match self {
            Self::Overflow => "!overflow",
            Self::Underflow => "!underflow",
            Self::Zero => "!divzero",
        }
    }
    pub fn message(self) -> &'static [u8] {
        match self {
            Self::Overflow => b"arithmetic overflow\n",
            Self::Underflow => b"arithmetic underflow\n",
            Self::Zero => b"division by zero\n",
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
