//! Axiom WebAssembly 1.0 and Component Model backend.

pub(crate) use axiom_core::{ast, frontend, mono};
#[cfg(test)]
pub(crate) use axiom_core::{check, parser};

pub(crate) mod opt {
    pub(crate) use axiom_core::opt::{generic_types, mono, shorthand, walk};
    pub(crate) use axiom_ssa::opt::ssa;
}

pub mod backend;
pub use backend::{codegen_wasm, embed_component};
