//! Axiom — An AI-Native, Proof-Carrying, Multi-Target Programming Language.

pub use axiom_ai::ai;
pub mod backend;
pub mod bench;
pub mod cli;
pub use axiom_ai::doc;
pub use axiom_core::frontend;
pub mod opt;
pub mod runtime;
pub use axiom_core::stdlib;
pub use axiom_core::verify;
pub use axiom_rt::util;

pub use axiom_build_id::build_id;

// Ergonomic flat re-exports so internal modules and tests stay concise.
pub use ai::{
    acp, autofix, bindgen, cert, debug_map, diff_fuzz, eval_probe, fuzzer, heal, infer_specs, lsp,
    mem_profile, migrate, migration_patch, oracle, ownership_fuzz, patch, rewrite, ship, studio,
    superopt, synth,
};
pub use backend::{
    codegen_arm64, codegen_llvm, codegen_metal, codegen_ssa_arm64, codegen_ssa_x86_64,
    codegen_wasm, codegen_x86_64, daemon, inc_jit, jit_rt, tier_split,
};
pub use bench::compare as compare_bench;
pub use frontend::{ast, fmt, lexer, parser, workspace};
pub use opt::{egraph, mono, ssa};
pub use runtime::{cluster_sim, durable_sqlite, server, sim};
pub use util::{json, sha256};
pub use verify::{alethe, check, csg, incremental, smt, test_cache, z3_pool};
