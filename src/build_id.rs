//! Build identifier derived from the compiler sources.
//!
//! Kept in its own leaf module so editing another file does not force recompilation
//! of every module or integration test that records the compiler build ID.

const BUILD_ID: &str = include_str!(concat!(env!("OUT_DIR"), "/build_id.txt"));

/// Hex digest identifying this compiler build's `src/` tree.
pub fn build_id() -> &'static str {
    BUILD_ID.trim()
}
