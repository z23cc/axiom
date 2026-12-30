// Keep LC_MAIN in __TEXT. The Axiom linker grows the final RX segment
// without moving any of the runtime's code, data, or dyld fixups.
.text
.globl _main
_main:
    b _axiom_payload
.globl _axiom_link_malloc
_axiom_link_malloc:
    b _malloc
.globl _axiom_link_free
_axiom_link_free:
    b _free
.globl _axiom_link_abs
_axiom_link_abs:
    b _abs
.globl _axiom_link_labs
_axiom_link_labs:
    b _labs
.globl _axiom_link_llabs
_axiom_link_llabs:
    b _llabs
.globl _axiom_link_strlen
_axiom_link_strlen:
    b _strlen
.globl _axiom_link_strstr
_axiom_link_strstr:
    b _strstr

.section __AXIOM,__text,regular,pure_instructions
.p2align 2
.globl _axiom_payload
_axiom_payload:
    brk #0
