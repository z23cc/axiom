//! Axiom LLVM IR, bare-metal, Metal GPU, and native embedding backend.

#[cfg(test)]
pub(crate) use axiom_core::parser;
pub(crate) use axiom_core::{ast, mono};
pub(crate) use axiom_rt::util;
pub(crate) use axiom_ssa::opt::ssa;

pub(crate) mod opt {
    pub(crate) use axiom_core::opt::{concurrent, generic_types, unique_names};
    pub(crate) use axiom_ssa::opt::egraph;
}

pub mod backend;
pub use backend::{bare, codegen_llvm, codegen_metal, embed_native};
