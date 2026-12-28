//! E-Graph equality saturation optimizer, GPU/SoA kernel fusion, zero-cost specialization, generic ADT & SoA lowering, and deterministic MVS auto-drop pass.
pub mod drop_pass;
pub mod egraph;
pub mod generic_types;
pub mod mono;
pub mod soa_vec;
