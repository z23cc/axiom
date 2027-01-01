//! AST-level optimization passes: e-graph equality saturation, specialization,
//! generic ADT & SoA lowering, concurrent lowering, MVS drop pass, and escape-analysis arenas.
pub mod auto_arena;
pub(crate) mod c_abi;
pub mod concurrent;
pub(crate) mod contracts;
pub mod drop_pass;
pub mod egraph;
pub mod generic_fns;
pub(crate) mod generic_growth;
pub mod generic_types;
pub mod mono;
pub mod operands;
pub(crate) mod reduction;
pub mod scoped;
pub mod shorthand;
pub mod soa_vec;
pub(crate) mod struct_eq;
pub mod unions;
pub mod unique_names;
pub mod walk;

/// Number of iterations of an unsigned, exclusive-end fill. Reject a
/// stride whose final increment would overflow, even after the last push.
pub fn fill_trips(start: i128, end: i128, step: i128) -> Option<i128> {
    let start = u64::try_from(start).ok()?;
    let end = u64::try_from(end).ok()?;
    let step = u64::try_from(step).ok()?;
    if step == 0 {
        return None;
    }
    let trips = end.saturating_sub(start).div_ceil(step);
    (trips <= (u64::MAX - start) / step).then_some(i128::from(trips))
}
