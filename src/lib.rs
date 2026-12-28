//! Axiom — An AI-Native, Proof-Carrying, Multi-Target Programming Language.

pub mod ai;
pub mod backend;
pub mod bench;
pub mod cli;
pub mod frontend;
pub mod opt;
pub mod runtime;
pub mod util;
pub mod verify;

// Ergonomic flat re-exports so internal modules and tests stay concise.
pub use ai::{
    acp, autofix, bindgen, cert, fuzzer, lsp, migrate, oracle, patch, ship, studio, synth,
};
pub use backend::{
    codegen_arm64, codegen_llvm, codegen_metal, codegen_wasm, codegen_x86_64, jit_rt, tier_split,
};
pub use bench::compare as compare_bench;
pub use frontend::{ast, fmt, lexer, parser, workspace};
pub use opt::{egraph, mono, ssa};
pub use runtime::{cluster_sim, durable_sqlite, server, sim};
pub use util::{json, sha256};
pub use verify::{check, csg, incremental, smt, z3_pool};
