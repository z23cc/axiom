//! Direct ARM64/x86_64 native backends, native object/linker, and incremental JIT.

#[allow(unused_imports)]
pub(crate) use axiom_core::integer;
#[allow(unused_imports)]
pub(crate) use axiom_rt::{jit_rt, worker};
#[allow(unused_imports)]
pub(crate) use axiom_ssa::backend::{
    console_part, ensure_output_dir, fast, jit_entry, jit_entry_kind, layout, narrow, record_index,
    shown_result, strbuf_borrow, table, vec_stream,
};

pub mod codegen_arm64;
pub mod codegen_ssa_arm64;
pub mod codegen_ssa_x86_64;
pub mod codegen_x86_64;
pub mod inc_jit;
#[cfg(test)]
mod integer_rules;
pub mod native_obj;
