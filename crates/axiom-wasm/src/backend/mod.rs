//! WebAssembly backend modules and private upstream aliases.

#[allow(unused_imports)]
pub(crate) use axiom_core::integer;
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, worker};
#[allow(unused_imports)]
pub(crate) use axiom_ssa::backend::{
    console_part, ensure_output_dir, fast, jit_entry, jit_entry_kind, layout, narrow, record_index,
    shown_result, strbuf_borrow, table, vec_stream,
};

pub mod codegen_wasm;
pub mod embed_component;
