//! Hardware enters a dedicated vector. Its ordinary Axiom handler can also
//! be called normally without executing an interrupt return instruction.
mod aarch64;
mod riscv64;
mod x86_64;

use crate::ast::*;

pub(super) fn emit(m: &Module, getter: &ExternFnDef, target: &str) -> Result<String, String> {
    let link = &getter.link_name;
    let (name, error) = if let Some(name) = link.strip_prefix("bare_exception_") {
        (name, true)
    } else {
        (
            link.strip_prefix("bare_interrupt_")
                .ok_or("invalid interrupt getter")?,
            false,
        )
    };
    if !getter.params.is_empty() || getter.ret_ty != TypeExpr::U64 {
        return Err(format!("{link} expects () -> u64 uses {{ Ffi }}"));
    }
    if error && target != "x86_64-unknown-none" {
        return Err(format!(
            "{link} requires an x86_64 vector with a CPU-pushed error code"
        ));
    }
    let Some(handler) = m.items.iter().find_map(|item| match item {
        Item::Fn(f) if f.name == name => Some(f),
        _ => None,
    }) else {
        return Err(format!("{link}: missing interrupt handler '{name}'"));
    };
    if !matches!(
        handler.params.as_slice(),
        [Param {
            ty: TypeExpr::U64,
            mode: ParamMode::Read,
            ..
        }]
    ) || handler.ret_ty != TypeExpr::Unit
        || !handler.type_params.is_empty()
        || !handler.fails.is_empty()
        || !handler.requires.is_empty()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(format!(
            "{link} requires fn {name}(frame: u64) without a result, preconditions, generics or fails"
        ));
    }
    let symbol = format!("axiom_fn_{name}");
    let code = match target {
        "x86_64-unknown-none" => x86_64::stub(&symbol, error),
        "aarch64-unknown-none" => aarch64::stub(&symbol, false),
        "riscv64-unknown-none" => riscv64::stub(&symbol, false),
        _ => return Err(format!("unsupported interrupt target {target}")),
    };
    let asm = super::assembly(&code)?;
    let vector = if error {
        format!("bare_error_vector_{name}")
    } else {
        format!("bare_vector_{name}")
    };
    // mtvec direct mode reserves the bottom two bits even on RV64C.
    Ok(format!(
        r#"define void @{vector}() naked noinline noredzone align 16 {{
  call void asm sideeffect "{asm}", "~{{memory}}"()
  unreachable
}}
define i64 @{link}() noredzone {{
  ret i64 ptrtoint (ptr @{vector} to i64)
}}
"#
    ))
}
