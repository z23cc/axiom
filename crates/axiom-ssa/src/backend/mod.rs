//! Backend-shared SSA layout, borrow analysis, table planning, and entry-point helpers.

pub mod fast;
pub(crate) use axiom_core::integer;
pub mod layout;
pub mod narrow;
pub mod record_index;
pub mod strbuf_borrow;
pub mod table;
pub mod vec_stream;

/// The runtime function that adds a value of type `ty` to the line of `Console.print`.
pub fn console_part(ty: &crate::opt::ssa::SsaType) -> &'static str {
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
pub fn jit_entry<'a>(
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
pub fn shown_result(entry: &crate::ast::FnDef) -> Result<&crate::ast::TypeExpr, String> {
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
pub fn jit_entry_kind(module: &crate::ast::Module, entry: &str) -> Result<u8, String> {
    use crate::ast::TypeExpr;

    Ok(match shown_result(jit_entry(module, entry)?)? {
        TypeExpr::I64 => 1,
        TypeExpr::F64 => 2,
        TypeExpr::Bool => 3,
        _ => 0,
    })
}

/// Create parent directories for an output binary/component path if needed.
pub fn ensure_output_dir(out_bin: &std::path::Path) -> Result<(), String> {
    if let Some(parent) = out_bin.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
    }
    Ok(())
}
