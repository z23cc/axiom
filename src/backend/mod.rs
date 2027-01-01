//! Multi-target compilation backends re-exported from the workspace crates.
pub use axiom_ai::backend::{daemon, tier_split};
pub use axiom_direct::backend::{
    codegen_arm64, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64, inc_jit, native_obj,
};
pub(crate) use axiom_llvm::backend::{bare, embed_native};
pub use axiom_llvm::backend::{codegen_llvm, codegen_metal};
pub use axiom_rt::{jit_rt, worker};
pub(crate) use axiom_ssa::backend::{fast, jit_entry};
pub use axiom_wasm::backend::codegen_wasm;
pub(crate) use axiom_wasm::backend::embed_component;
