//! Axiom AI-native toolchain (ACP/MCP, LSP, semantic workspace, doc index, oracle, fuzzer, patch/rewrite, daemon, tier splitter, and HTTP/RPC server).

pub(crate) use axiom_core::{
    ast, check, cluster_sim, csg, durable_sqlite, fmt, frontend, incremental, lexer, mono, parser,
    smt, stdlib, verify, workspace, z3_pool,
};
pub(crate) use axiom_direct::backend::{codegen_arm64, codegen_x86_64};
pub(crate) use axiom_direct::runtime::sim;
pub(crate) use axiom_llvm::backend::codegen_llvm;
pub(crate) use axiom_rt::{json, sha256, util};
pub(crate) use axiom_ssa::opt::egraph;
pub(crate) use axiom_wasm::backend::codegen_wasm;

pub(crate) mod opt {
    pub(crate) use axiom_core::opt::{
        concurrent, drop_pass, generic_fns, generic_types, mono, scoped, shorthand, soa_vec,
        unique_names, walk,
    };
}

pub mod ai;
pub mod backend;
pub mod doc;
pub mod runtime;

pub use ai::{
    acp, autofix, bindgen, cert, debug_map, diff_fuzz, eval_probe, fuzzer, heal, infer_specs, lsp,
    mem_profile, migrate, migration_patch, oracle, ownership_fuzz, patch, rewrite, ship, studio,
    superopt, synth,
};
pub use backend::{daemon, tier_split};
pub use runtime::server;
