//! LLVM, Metal, bare-metal, and native-embedding backend modules.

pub(crate) use axiom_core::integer;
pub(crate) use axiom_ssa::backend::{layout, shown_result, strbuf_borrow, table};

pub mod bare;
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod embed_native;
