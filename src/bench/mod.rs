//! Reproducible performance and cross-language comparison benchmarks.
pub(crate) mod arena;
pub mod compare;
pub(crate) mod suite;

pub use arena::{ArenaConfig, render_arena_human, render_arena_json, run_cross_language_arena};
pub use suite::run_full_benchmark_suite;
