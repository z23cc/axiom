.text
.globl axiom_link_malloc
.type axiom_link_malloc,@function
axiom_link_malloc:
    jmp malloc@PLT
.globl axiom_link_free
.type axiom_link_free,@function
axiom_link_free:
    jmp free@PLT
.globl axiom_link_abs
.type axiom_link_abs,@function
axiom_link_abs:
    jmp abs@PLT
.globl axiom_link_labs
.type axiom_link_labs,@function
axiom_link_labs:
    jmp labs@PLT
.globl axiom_link_llabs
.type axiom_link_llabs,@function
axiom_link_llabs:
    jmp llabs@PLT
.globl axiom_link_strlen
.type axiom_link_strlen,@function
axiom_link_strlen:
    jmp strlen@PLT
.globl axiom_link_strstr
.type axiom_link_strstr,@function
axiom_link_strstr:
    jmp strstr@PLT

// The C startup code calls the first byte of the Axiom payload.
.section .axiom,"ax",@progbits
.globl main
.type main,@function
main:
    ud2
.section .note.GNU-stack,"",@progbits
