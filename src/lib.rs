//! Axiom — An AI-Native, Proof-Carrying, Multi-Target Programming Language.
//!
//! Architecture overview:
//! - [`frontend`]: AST, lexer, recursive-descent parser, canonical formatter, and multi-file `import` loader.
//! - [`verify`]: Tier 0 static safety checker (MVS, affine typestates, effects, information flow, tiers),
//!   Tier 1 modular Z3 SMT verifier, content-addressed semantic graph (CSG), and Salsa-style incremental cache.
//! - [`backend`]: LLVM 23 native codegen (SoA tables, proof-guided `nuw`, Metal GPU), WebAssembly 1.0 emitter,
//!   and automatic `@server`/`@client` multi-tier splitter.
//! - [`runtime`]: Deterministic Virtual World interpreter, Tier 2 simulator with input shrinking,
//!   ACID `libsqlite3` durable storage, and live full-stack HTTP/RPC server.
//! - [`ai`]: Agent Compiler Protocol (`DiagnosticIR` + MCP JSON-RPC 2.0), transactional AST patching with
//!   Axiom Lock, `axiom fix` auto-repair/SyGuS synthesizer, and interactive Web Studio.
//! - [`bench`]: Live performance and objective cross-language comparison suites.

pub mod ai;
pub mod backend;
pub mod bench;
pub mod cli;
pub mod frontend;
pub mod runtime;
pub mod util;
pub mod verify;

// Ergonomic flat re-exports so internal modules and tests stay concise.
pub use ai::{acp, autofix, patch, studio};
pub use backend::{codegen_llvm, codegen_wasm, tier_split};
pub use bench::compare as compare_bench;
pub use frontend::{ast, fmt, lexer, parser, workspace};
pub use runtime::{durable_sqlite, server, sim};
pub use util::json;
pub use verify::{check, csg, incremental, smt};
