use std::fmt::Write;

/// Raw AT&T assembly for a naked, same-privilege long-mode IDT entry.
/// The handler sees consecutive 64-bit slots at increasing addresses:
/// r15..r8, rdi, rsi, rbp, rbx, rdx, rcx, rax, error (zero if absent),
/// RIP, CS, RFLAGS, old RSP, SS. Long mode saves RSP and SS even at the
/// same privilege level. The caller must match error_code to the vector.
///
/// Assumes a usable kernel stack, no red zone in interrupted code, and a
/// returning SysV handler whose entire call tree uses only integer registers.
/// The gate controls interrupt masking. IRETQ restores the interrupted flags.
pub(super) fn stub(handler: &str, error_code: bool) -> String {
    const REGS: [&str; 15] = [
        "rax", "rcx", "rdx", "rbx", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
        "r14", "r15",
    ];

    let mut asm = String::new();
    if !error_code {
        asm.push_str("pushq $0\n");
    }
    for reg in REGS {
        writeln!(asm, "pushq %{reg}").unwrap();
    }
    // Keep the pre-alignment frame pointer in a SysV callee-saved register.
    asm.push_str("cld\nmovq %rsp, %r12\nmovq %rsp, %rdi\nandq $-16, %rsp\n");
    writeln!(asm, "callq {handler}").unwrap();
    asm.push_str("movq %r12, %rsp\n");
    for reg in REGS.iter().rev() {
        writeln!(asm, "popq %{reg}").unwrap();
    }
    asm.push_str("addq $8, %rsp\niretq");
    asm
}
