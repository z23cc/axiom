//! Static verification pipeline: Tier 0 safety checker, Tier 1 Z3 SMT verifier, persistent Z3 daemon pool, CSG, and incremental cache.
pub mod alethe;
pub mod builtins;
pub mod check;
pub mod csg;
pub(crate) mod effects;
pub(crate) mod expr_ty;
mod habits;
pub mod incremental;
pub mod smt;
pub(crate) mod solver;
pub mod z3_pool;
