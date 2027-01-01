//! Multi-target compilation backends: Ultra-fast direct ARM64 Mach-O (`--fast`) & Linux x86_64 ELF64, in-process Zero-LLVM JIT runtime bridge (`jit_rt`), LLVM native SoA/Metal GPU, MSL compiler, WebAssembly 1.0, and multi-tier splitter.
pub(crate) mod bare;
pub mod codegen_arm64;
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod codegen_ssa_arm64;
pub mod codegen_ssa_x86_64;
pub mod codegen_wasm;
pub mod codegen_x86_64;
pub mod daemon;
pub(crate) mod embed_component;
pub(crate) mod embed_native;
pub(crate) use axiom_ssa::backend::fast;
pub mod inc_jit;
pub(crate) use axiom_core::integer;
#[cfg(test)]
mod integer_rules;
pub use axiom_rt::jit_rt;
pub(crate) use axiom_ssa::backend::layout;
pub(crate) use axiom_ssa::backend::narrow;
pub mod native_obj;
pub(crate) use axiom_ssa::backend::record_index;
pub(crate) use axiom_ssa::backend::strbuf_borrow;
pub(crate) use axiom_ssa::backend::table;
pub mod tier_split;
pub use axiom_rt::worker;
pub(crate) use axiom_ssa::backend::vec_stream;

pub(crate) use axiom_ssa::backend::{console_part, jit_entry, jit_entry_kind, shown_result};
