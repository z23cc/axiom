//! Axiom direct native code generators (ARM64 Mach-O, x86_64 ELF64, SSA-Direct, incremental JIT, native object linker) and Tier-2 simulator/sweep runtime.

#[allow(unused_imports)]
pub(crate) use axiom_build_id::build_id;
#[allow(unused_imports)]
pub(crate) use axiom_core::{
    alethe, ast, check, cluster_sim, csg, durable_sqlite, fmt, frontend, incremental, integer,
    lexer, mono, parser, smt, stdlib, verify, workspace, z3_pool,
};
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, json, sha256, util, worker};
#[allow(unused_imports)]
pub(crate) use axiom_ssa::opt::{egraph, ssa};

pub(crate) mod opt {
    #[allow(unused_imports)]
    pub(crate) use axiom_core::opt::{
        auto_arena, c_abi, concurrent, contracts, drop_pass, fill_trips, generic_fns,
        generic_growth, generic_types, mono, operands, reduction, scoped, shorthand, soa_vec,
        struct_eq, unions, unique_names, walk,
    };
    #[allow(unused_imports)]
    pub(crate) use axiom_ssa::opt::{egraph, ssa};
}

pub mod backend;
pub mod runtime;

pub use backend::{
    codegen_arm64, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64, inc_jit, native_obj,
};
pub use runtime::{sim, sweep};
