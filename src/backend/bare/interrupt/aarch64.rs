//! EL1h vector entries branch here without linking or clobbering registers.
//! SP_EL1 must be 16-byte aligned with room for the frame and handler stack.
//! Keep exceptions masked through the save and restore sequences. The handler
//! and its callees must avoid FP/SIMD and other unsaved extended state.
//!
//! The handler receives a pointer to 36 consecutive 64-bit words in x0.
//! Words 0..=30 hold x0..=x30, word 31 is padding, and words 32..=35 hold
//! ELR_EL1, SPSR_EL1, ESR_EL1 and FAR_EL1. Entry SP is frame + 288.
//! ESR and FAR are meaningful only for exceptions that define them.
//! Edits to saved registers take effect on return.

pub(super) fn stub(handler: &str, error_code: bool) -> String {
    assert!(!error_code, "AArch64 has no stacked error code");
    format!(
        r#"sub sp, sp, #288
stp x0, x1, [sp, #0]
stp x2, x3, [sp, #16]
stp x4, x5, [sp, #32]
stp x6, x7, [sp, #48]
stp x8, x9, [sp, #64]
stp x10, x11, [sp, #80]
stp x12, x13, [sp, #96]
stp x14, x15, [sp, #112]
stp x16, x17, [sp, #128]
stp x18, x19, [sp, #144]
stp x20, x21, [sp, #160]
stp x22, x23, [sp, #176]
stp x24, x25, [sp, #192]
stp x26, x27, [sp, #208]
stp x28, x29, [sp, #224]
stp x30, xzr, [sp, #240]
mrs x0, elr_el1
mrs x1, spsr_el1
stp x0, x1, [sp, #256]
mrs x0, esr_el1
mrs x1, far_el1
stp x0, x1, [sp, #272]
mov x0, sp
bl {handler}
ldp x0, x1, [sp, #272]
msr esr_el1, x0
msr far_el1, x1
ldp x0, x1, [sp, #256]
msr elr_el1, x0
msr spsr_el1, x1
ldr x30, [sp, #240]
ldp x28, x29, [sp, #224]
ldp x26, x27, [sp, #208]
ldp x24, x25, [sp, #192]
ldp x22, x23, [sp, #176]
ldp x20, x21, [sp, #160]
ldp x18, x19, [sp, #144]
ldp x16, x17, [sp, #128]
ldp x14, x15, [sp, #112]
ldp x12, x13, [sp, #96]
ldp x10, x11, [sp, #80]
ldp x8, x9, [sp, #64]
ldp x6, x7, [sp, #48]
ldp x4, x5, [sp, #32]
ldp x2, x3, [sp, #16]
ldp x0, x1, [sp, #0]
add sp, sp, #288
eret"#
    )
}
