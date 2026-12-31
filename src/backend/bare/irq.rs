use crate::ast::*;

pub(super) fn emit(f: &ExternFnDef, target: &str) -> Result<String, String> {
    let name = f.link_name.as_str();
    let (params, result, signature) = match name {
        "bare_irq_save" => (&[][..], TypeExpr::U64, "() -> u64"),
        "bare_irq_restore" => (&[TypeExpr::U64][..], TypeExpr::Unit, "(state: u64)"),
        "bare_halt" | "bare_barrier" => (&[][..], TypeExpr::Unit, "()"),
        _ => return Err(format!("unknown bare IRQ intrinsic {name}")),
    };
    if f.ret_ty != result
        || !f.params.iter().all(|p| p.mode == ParamMode::Read)
        || !f.params.iter().map(|p| &p.ty).eq(params)
    {
        return Err(format!(
            "expected extern fn {name}{signature} uses {{ Ffi }}"
        ));
    }

    // Restore only the interrupt mask. Other status bits may have changed since save.
    let (save, restore, halt, barrier, input) = match target {
        "aarch64-unknown-none" => (
            r"mrs $0, daif\0Amsr daifset, #2",
            r"tbz $0, #7, 2f\0Amsr daifset, #2\0Ab 3f\0A2: msr daifclr, #2\0A3:",
            "wfi",
            "dmb sy",
            "r",
        ),
        "x86_64-unknown-none" => (
            r"pushfq\0Apopq $0\0Acli",
            r"testq $$512, $0\0Ajz 2f\0Asti\0Ajmp 3f\0A2: cli\0A3:",
            "hlt",
            "mfence",
            "r,~{flags}",
        ),
        "riscv64-unknown-none" => (
            "csrrci $0, mstatus, 8",
            r"andi t0, $0, 8\0Abeqz t0, 2f\0Acsrsi mstatus, 8\0Aj 3f\0A2: csrci mstatus, 8\0A3:",
            "wfi",
            "fence iorw, iorw",
            "r,~{t0}",
        ),
        _ => return Err(format!("unsupported target {target} for {name}")),
    };
    let (ret, args, body) = match name {
        "bare_irq_save" => (
            "i64",
            "",
            format!(
                r#" %state = call i64 asm sideeffect "{save}", "=r,~{{memory}}"()
  ret i64 %state"#
            ),
        ),
        "bare_irq_restore" => (
            "void",
            "i64 %state",
            format!(
                r#" call void asm sideeffect "{restore}", "{input},~{{memory}}"(i64 %state)
  ret void"#
            ),
        ),
        _ => {
            let asm = if name == "bare_halt" { halt } else { barrier };
            (
                "void",
                "",
                format!(
                    r#" call void asm sideeffect "{asm}", "~{{memory}}"()
  ret void"#
                ),
            )
        }
    };
    Ok(format!(
        "define {ret} @{name}({args}) noredzone {{\n {body}\n}}\n"
    ))
}
