//! Build identifier derived from the compiler workspace sources.
//!
//! Kept in its own tiny leaf crate with a non-inlined function signature so its `.rmeta`
//! never changes on source edits — Cargo's pipelined early-cutoff prevents downstream
//! compiler crates from recompiling when only the build hash changes.

const BUILD_ID: &str = include_str!(concat!(env!("OUT_DIR"), "/build_id.txt"));

/// Hex digest identifying this compiler build's source tree.
#[inline(never)]
pub fn build_id() -> &'static str {
    BUILD_ID.trim()
}
