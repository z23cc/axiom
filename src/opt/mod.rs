//! Optimization passes re-exported from `axiom-core` and `axiom-ssa`.
pub use axiom_core::opt::{auto_arena, generic_types, mono};
pub use axiom_ssa::opt::{egraph, ssa};
