//! Axiom true SSA IR, SSA-backed optimization pipeline, and backend-shared layout/analysis helpers.

pub(crate) use axiom_core::{ast, frontend, mono, stdlib, verify};
#[cfg(test)]
pub(crate) use axiom_core::{parser, runtime};
pub(crate) use axiom_rt::util;

pub mod backend;
pub mod opt;

pub use opt::{egraph, ssa};
