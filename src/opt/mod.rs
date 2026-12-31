//! E-Graph equality saturation optimizer, true SSA middle-end IR, GPU/SoA kernel fusion, zero-cost specialization, generic ADT & SoA lowering, concurrent pthread/Channel lowering, deterministic MVS auto-drop pass, and automatic escape-analysis arena promotion.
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
pub(crate) mod operands;
pub(crate) mod reduction;
pub(crate) mod scoped;
pub(crate) mod shorthand;
pub mod soa_vec;
pub mod ssa;
pub(crate) mod struct_eq;
pub(crate) mod unions;
pub(crate) mod unique_names;
pub(crate) mod walk;

/// Number of iterations of an unsigned, exclusive-end fill. Reject a
/// stride whose final increment would overflow, even after the last push.
fn fill_trips(start: i128, end: i128, step: i128) -> Option<i128> {
    let start = u64::try_from(start).ok()?;
    let end = u64::try_from(end).ok()?;
    let step = u64::try_from(step).ok()?;
    if step == 0 {
        return None;
    }
    let trips = end.saturating_sub(start).div_ceil(step);
    (trips <= (u64::MAX - start) / step).then_some(i128::from(trips))
}
