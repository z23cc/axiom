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
pub(crate) mod fast;
pub mod inc_jit;
pub(crate) use axiom_core::integer;
#[cfg(test)]
mod integer_rules;
pub use axiom_rt::jit_rt;
pub(crate) mod layout;
mod narrow;
pub mod native_obj;
mod record_index;
pub(crate) mod strbuf_borrow;
mod table;
pub mod tier_split;
mod vec_stream;
pub use axiom_rt::worker;

/// The runtime function that adds a value of type `ty` to the line of `Console.print`.
pub(crate) fn console_part(ty: &crate::opt::ssa::SsaType) -> &'static str {
    use crate::opt::ssa::SsaType;

    match ty {
        SsaType::Str => "axiom_console_str",
        SsaType::F64 => "axiom_console_f64",
        SsaType::Bool => "axiom_console_bool",
        SsaType::I64 => "axiom_console_i64",
        _ => "axiom_console_u64",
    }
}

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

/// The type of the result that the entry point shows, without its labels.
fn shown_result(entry: &crate::ast::FnDef) -> Result<&crate::ast::TypeExpr, String> {
    use crate::ast::TypeExpr::*;

    let mut ty = &entry.ret_ty;
    while let Secret(_, inner) | Tainted(inner) = ty {
        ty = inner;
    }
    match ty {
        U64 | I64 | F64 | Bool | Key(_) | Unit => Ok(ty),
        _ => Err(format!(
            "line {}: the entry '{}' has the unsupported return type '{}'; a compiled program shows a number, a `bool` or nothing",
            entry.span.line,
            entry.name,
            ty.display()
        )),
    }
}

/// Decode the single result register using the specialized function's return type.
fn jit_entry_kind(module: &crate::ast::Module, entry: &str) -> Result<u8, String> {
    use crate::ast::TypeExpr;

    Ok(match shown_result(jit_entry(module, entry)?)? {
        TypeExpr::I64 => 1,
        TypeExpr::F64 => 2,
        TypeExpr::Bool => 3,
        _ => 0,
    })
}
