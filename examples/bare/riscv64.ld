ENTRY(_start)

PHDRS
{
    code PT_LOAD FLAGS(5);
    ram PT_LOAD FLAGS(6);
}

SECTIONS
{
    . = 0x80200000;
    /DISCARD/ : { *(.eh_frame .eh_frame.*) }
    .text : { KEEP(*(.text.boot)) *(.text .text.*) } :code
    .rodata : { *(.rodata .rodata.* .srodata .srodata.*) }
    . = ALIGN(4096);
    .data : { *(.data .data.* .sdata .sdata.*) } :ram
    .bss (NOLOAD) : { *(.bss .bss.* .sbss .sbss.*) *(COMMON) } :ram
    .stack (NOLOAD) : ALIGN(16) {
        . += 16K;
        __stack_top = .;
    } :ram
}
