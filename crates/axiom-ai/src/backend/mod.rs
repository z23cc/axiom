//! Resident daemon and multi-tier full-stack splitter, plus private upstream backend aliases.

#[allow(unused_imports)]
pub(crate) use axiom_core::integer;
#[allow(unused_imports)]
pub(crate) use axiom_direct::backend::{
    codegen_arm64, codegen_ssa_arm64, codegen_ssa_x86_64, codegen_x86_64, inc_jit, native_obj,
};
#[allow(unused_imports)]
pub(crate) use axiom_llvm::backend::{bare, codegen_llvm, codegen_metal, embed_native};
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, worker};
#[allow(unused_imports)]
pub(crate) use axiom_ssa::backend::{
    console_part, ensure_output_dir, fast, jit_entry, jit_entry_kind, layout, narrow, record_index,
    shown_result, strbuf_borrow, table, vec_stream,
};
#[allow(unused_imports)]
pub(crate) use axiom_wasm::backend::{codegen_wasm, embed_component};

pub mod daemon;
pub mod tier_split;
