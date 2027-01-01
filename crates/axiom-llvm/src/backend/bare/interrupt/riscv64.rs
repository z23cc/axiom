use std::fmt::Write;

/// RV64 M-mode trap entry for a naked function. The handler receives a pointer
/// to a 16-byte-aligned frame of 36 u64s: x0..x31 (x2 is the interrupted sp),
/// then mepc, mstatus, mcause and mtval. Return reloads the frame, so a handler
/// can adjust mepc before mret. Keep MIE clear in the saved mstatus.
///
/// Assumes an 8-byte-aligned writable machine stack with space for the frame,
/// alignment padding and handler, and valid gp/tp for the handler. No stack
/// switch or FP/vector save is performed. The handler must use integer state
/// only and leave interrupts disabled. Hardware supplies the cause in mcause.
pub(super) fn stub(handler: &str, error_code: bool) -> String {
    debug_assert!(!error_code, "only x86 has a stacked error code");
    const CSRS: [&str; 4] = ["mepc", "mstatus", "mcause", "mtval"];

    // Spill t0 before rounding sp down. Its temporary slot becomes either
    // x0 or x1, so recover it through the original sp before filling those.
    let mut asm = String::from(
        "addi sp, sp, -288\n\
         sd t0, 0(sp)\n\
         addi t0, sp, 288\n\
         andi sp, sp, -16\n\
         sd t0, 16(sp)\n\
         ld t0, -288(t0)\n",
    );
    for reg in 0..32 {
        if reg != 2 {
            writeln!(asm, "sd x{reg}, {}(sp)", reg * 8).unwrap();
        }
    }
    for (i, csr) in CSRS.iter().enumerate() {
        writeln!(asm, "csrr t0, {csr}\nsd t0, {}(sp)", 256 + i * 8).unwrap();
    }

    writeln!(asm, "mv a0, sp\ncall {handler}").unwrap();

    for (i, csr) in CSRS.iter().enumerate().rev() {
        writeln!(asm, "ld t0, {}(sp)\ncsrw {csr}, t0", 256 + i * 8).unwrap();
    }
    for reg in 1..32 {
        if reg != 2 {
            writeln!(asm, "ld x{reg}, {}(sp)", reg * 8).unwrap();
        }
    }
    asm.push_str("ld sp, 16(sp)\nmret\n");
    asm
}
