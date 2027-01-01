//! WebAssembly backend modules and private upstream aliases.

pub(crate) use axiom_ssa::backend::{ensure_output_dir, layout, strbuf_borrow};

pub mod codegen_wasm;
pub mod embed_component;
