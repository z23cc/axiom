//! E-Graph equality saturation optimizer, true SSA middle-end IR, GPU/SoA kernel fusion, zero-cost specialization, generic ADT & SoA lowering, concurrent pthread/Channel lowering, deterministic MVS auto-drop pass, and automatic escape-analysis arena promotion.
pub mod auto_arena;
pub mod concurrent;
pub mod drop_pass;
pub mod egraph;
pub mod generic_fns;
pub(crate) mod generic_growth;
pub mod generic_types;
pub mod mono;
pub mod soa_vec;
pub mod ssa;
