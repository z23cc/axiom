//! Reproducible performance and cross-language comparison benchmarks.
pub mod compare;
pub mod suite;

pub use suite::run_full_benchmark_suite;
