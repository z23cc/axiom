//! Axiom AI-native toolchain (ACP/MCP, LSP, semantic workspace, doc index, oracle, fuzzer, patch/rewrite, daemon, tier splitter, and HTTP/RPC server).

#[allow(unused_imports)]
pub(crate) use axiom_build_id::build_id;
#[allow(unused_imports)]
pub(crate) use axiom_core::{
    alethe, ast, check, cluster_sim, csg, durable_sqlite, fmt, frontend, incremental, integer,
    lexer, mono, parser, smt, stdlib, verify, workspace, z3_pool,
};
#[allow(unused_imports)]
pub(crate) use axiom_direct::backend::{
    codegen_arm64, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64, inc_jit, native_obj,
};
#[allow(unused_imports)]
pub(crate) use axiom_direct::runtime::{sim, sweep};
#[allow(unused_imports)]
pub(crate) use axiom_llvm::backend::{bare, codegen_llvm, codegen_metal, embed_native};
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, json, sha256, util, worker};
#[allow(unused_imports)]
pub(crate) use axiom_ssa::opt::{egraph, ssa};
#[allow(unused_imports)]
pub(crate) use axiom_wasm::backend::{codegen_wasm, embed_component};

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

pub mod ai;
pub mod backend;
pub mod doc;
pub mod runtime;

pub use ai::{
    acp, autofix, bindgen, cert, debug_map, diff_fuzz, fuzzer, heal, infer_specs, lsp, mem_profile,
    migrate, oracle, ownership_fuzz, patch, rewrite, ship, studio, superopt, synth,
};
pub use backend::{daemon, tier_split};
pub use runtime::server;
