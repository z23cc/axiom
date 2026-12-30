//! Multi-target compilation backends: Ultra-fast direct ARM64 Mach-O (`--fast`) & Linux x86_64 ELF64, in-process Zero-LLVM JIT runtime bridge (`jit_rt`), LLVM native SoA/Metal GPU, MSL compiler, WebAssembly 1.0, and multi-tier splitter.
pub mod codegen_arm64;
pub mod codegen_llvm;
pub mod codegen_metal;
pub mod codegen_ssa_arm64;
pub mod codegen_ssa_x86_64;
pub mod codegen_wasm;
pub mod codegen_x86_64;
pub mod daemon;
pub mod inc_jit;
mod integer;
pub mod jit_rt;
pub(crate) mod layout;
pub mod native_obj;
pub(crate) mod strbuf_borrow;
mod table;
pub mod tier_split;
pub mod worker;

/// Both native JIT stubs call a zero-argument function.
pub(crate) fn jit_entry<'a>(
    module: &'a crate::ast::Module,
    entry: &str,
) -> Result<&'a crate::ast::FnDef, String> {
    use crate::ast::Item;

    let f = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(f) if f.name == entry => Some(f),
            _ => None,
        })
        .ok_or_else(|| format!("unknown function '{entry}'"))?;
    if !f.params.is_empty() {
        return Err(format!(
            "function '{entry}' expects {} args, got 0",
            f.params.len()
        ));
    }
    Ok(f)
}

/// Decode the single result register using the specialized function's return type.
fn jit_entry_kind(module: &crate::ast::Module, entry: &str) -> Result<u8, String> {
    use crate::ast::TypeExpr;

    let f = jit_entry(module, entry)?;
    match f.ret_ty {
        TypeExpr::I64 => Ok(1),
        TypeExpr::F64 => Ok(2),
        TypeExpr::Bool => Ok(3),
        TypeExpr::U64 | TypeExpr::Key(_) | TypeExpr::Unit => Ok(0),
        // Aggregate results can require a hidden return buffer the stub cannot supply.
        _ => Err(format!(
            "JIT entry '{entry}' has unsupported return type '{}' (expected a scalar or unit)",
            f.ret_ty.display()
        )),
    }
}
