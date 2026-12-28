//! Static verification pipeline: Tier 0 safety checker, Tier 1 Z3 SMT verifier, persistent Z3 daemon pool, CSG, and incremental cache.
pub mod check;
pub mod csg;
pub mod incremental;
pub mod smt;
pub mod z3_pool;
