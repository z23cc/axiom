//! Optimization passes (AST passes from `axiom-core` plus true SSA IR from `axiom-ssa`).
pub use axiom_core::opt::{
    auto_arena, c_abi, concurrent, contracts, drop_pass, fill_trips, generic_fns, generic_growth,
    generic_types, mono, operands, reduction, scoped, shorthand, soa_vec, struct_eq, unions,
    unique_names, walk,
};
pub use axiom_ssa::opt::{egraph, ssa};
