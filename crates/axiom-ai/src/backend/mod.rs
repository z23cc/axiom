//! Resident daemon and multi-tier full-stack splitter, plus private upstream backend aliases.

#[cfg(test)]
pub(crate) use axiom_direct::backend::codegen_arm64;
pub(crate) use axiom_direct::backend::{codegen_x86_64, inc_jit};
pub(crate) use axiom_llvm::backend::codegen_llvm;
pub(crate) use axiom_rt::{jit_rt, worker};

pub mod daemon;
pub mod tier_split;
