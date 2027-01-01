//! Axiom true SSA IR, SSA-backed optimization pipeline, and backend-shared layout/analysis helpers.

// Private crate-local aliases for `axiom-core` and `axiom-rt` so existing `crate::...`
// paths resolve without re-exporting upstream crates in `.rmeta`.
#[allow(unused_imports)]
pub(crate) use axiom_core::{
    alethe, ast, check, cluster_sim, csg, durable_sqlite, fmt, frontend, incremental, integer,
    lexer, mono, parser, runtime, smt, stdlib, verify, workspace, z3_pool,
};
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, json, sha256, util, worker};

pub mod backend;
pub mod opt;

pub use opt::{egraph, ssa};
