//! Axiom LLVM IR, bare-metal, Metal GPU, and native embedding backend.

#[allow(unused_imports)]
pub(crate) use axiom_core::{
    alethe, ast, check, cluster_sim, csg, durable_sqlite, fmt, frontend, incremental, integer,
    lexer, mono, parser, runtime, smt, stdlib, verify, workspace, z3_pool,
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
pub use backend::{bare, codegen_llvm, codegen_metal, embed_native};
