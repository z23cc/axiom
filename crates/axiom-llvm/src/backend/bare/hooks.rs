use crate::ast::*;

pub(super) fn emit(m: &Module, target: &str) -> Result<String, String> {
    if !matches!(
        target,
        "aarch64-unknown-none" | "x86_64-unknown-none" | "riscv64-unknown-none"
    ) {
        return Err(format!("unsupported bare target {target}"));
    }

    let mut handler = false;
    let mut alloc = false;
    let mut free = false;
    let mut bare_alloc = false;
    let mut bare_free = false;
    for item in &m.items {
        let (external, name, params, ret, valid) = match item {
            Item::Fn(f) => (
                false,
                f.name.as_str(),
                &f.params,
                &f.ret_ty,
                // The compiler-generated caller cannot prove user preconditions.
                f.type_params.is_empty() && f.fails.is_empty() && f.requires.is_empty(),
            ),
            Item::ExternFn(f) => (
                true,
                f.link_name.as_str(),
                &f.params,
                &f.ret_ty,
                matches!(f.uses.as_deref(), Some([effect]) if effect == "Ffi"),
            ),
            _ => continue,
        };
        let (present, arity, result) = match (external, name) {
            (false, "fault_handler") => (&mut handler, 1, TypeExpr::Unit),
            (false, "kernel_alloc") => (&mut alloc, 2, TypeExpr::U64),
            (false, "kernel_free") => (&mut free, 3, TypeExpr::Unit),
            (true, "bare_alloc") => (&mut bare_alloc, 2, TypeExpr::U64),
            (true, "bare_free") => (&mut bare_free, 3, TypeExpr::Unit),
            _ => continue,
        };
        if !valid
            || params.len() != arity
            || *ret != result
            || params
                .iter()
                .any(|p| p.mode != ParamMode::Read || p.ty != TypeExpr::U64)
        {
            let args = vec!["u64"; arity].join(", ");
            let effects = if external {
                " uses { Ffi }"
            } else {
                " without preconditions"
            };
            return Err(format!(
                "invalid bare hook signature: expected {name}({args}) -> {}{effects}",
                result.display()
            ));
        }
        *present = true;
    }
    if alloc != free || ((bare_alloc || bare_free) && !alloc) {
        return Err("bare allocation requires both kernel_alloc and kernel_free".into());
    }

    let mut ir = String::from(
        "declare void @llvm.trap()\n\ndefine void @axiom_fault(i32 %code) noredzone noreturn {\n",
    );
    if handler {
        ir.push_str(
            "  %wide = zext i32 %code to i64\n  call i64 @axiom_fn_fault_handler(i64 %wide)\n",
        );
    }
    ir.push_str("  call void @llvm.trap()\n  unreachable\n}\n");
    if bare_alloc {
        ir.push_str(
            "
define i64 @bare_alloc(i64 %size, i64 %align) noredzone {
  %addr = call i64 @axiom_fn_kernel_alloc(i64 %size, i64 %align)
  ret i64 %addr
}
",
        );
    }
    if bare_free {
        ir.push_str(
            "
define void @bare_free(i64 %addr, i64 %size, i64 %align) noredzone {
  call i64 @axiom_fn_kernel_free(i64 %addr, i64 %size, i64 %align)
  ret void
}
",
        );
    }
    Ok(ir)
}
