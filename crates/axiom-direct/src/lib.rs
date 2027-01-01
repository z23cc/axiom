//! Axiom direct native code generators (ARM64 Mach-O, x86_64 ELF64, SSA-Direct, incremental JIT, native object linker) and Tier-2 simulator/sweep runtime.

#[cfg(test)]
pub(crate) use axiom_core::mono;
pub(crate) use axiom_core::{ast, fmt, frontend, lexer, parser, stdlib, verify};
const DIRECT_BUILD_ID: &str = include_str!(concat!(env!("OUT_DIR"), "/direct_build_id.txt"));

pub(crate) fn build_id() -> &'static str {
    DIRECT_BUILD_ID.trim()
}
pub(crate) use axiom_rt::{sha256, util};
pub(crate) use axiom_ssa::opt::egraph;
#[cfg(test)]
pub(crate) use axiom_ssa::opt::ssa;

pub(crate) mod opt {
    #[cfg(test)]
    pub(crate) use axiom_core::opt::shorthand;
    pub(crate) use axiom_core::opt::{concurrent, mono};
    pub(crate) use axiom_ssa::opt::{egraph, ssa};
}

pub mod backend;
pub mod runtime;

pub use backend::{
    codegen_arm64, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64, inc_jit, native_obj,
};
pub use runtime::{sim, sweep};
