//! Reproducible performance and cross-language comparison benchmarks.
pub mod arena;
pub mod compare;
pub mod suite;

pub use arena::{render_arena_human, render_arena_json, run_cross_language_arena, ArenaConfig};
pub use suite::run_full_benchmark_suite;
