//! Core Axiom compiler layers: frontend (lexer, parser, AST, formatter, workspace),
//! stdlib linker, static verification (type/ownership/borrow checker + Z3 SMT prover),
//! AST-level optimization passes, deterministic interpreter, and pure syntax rewriting.

pub mod frontend;
pub mod integer;
pub mod opt;
pub mod rewrite_core;
pub mod runtime;
pub mod stdlib;
pub mod syntax_fix;
pub mod verify;

// Internal crate-local aliases (private, so they do not bloat `.rmeta` exports).
const CORE_BUILD_ID: &str = include_str!(concat!(env!("OUT_DIR"), "/core_build_id.txt"));

pub(crate) fn build_id() -> &'static str {
    CORE_BUILD_ID.trim()
}
pub(crate) use axiom_rt::{json, sha256, util};
pub(crate) mod backend {
    pub use axiom_rt::jit_rt;
}
pub(crate) mod ai {
    pub use crate::syntax_fix;
}
pub(crate) use crate::rewrite_core as rewrite;

// Flat re-exports used internally and by downstream workspace crates.
pub use frontend::{ast, fmt, lexer, parser, workspace};
pub use opt::{egraph, mono};
pub use runtime::{cluster_sim, durable_sqlite};
pub use verify::{alethe, check, csg, incremental, smt, test_cache, z3_pool};
