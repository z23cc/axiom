ENTRY(_start)
SECTIONS
{
    . = 0x7c00;
    .boot : { KEEP(*(.text.boot)) }
    .signature 0x7dfe : { SHORT(0xaa55) }
    /DISCARD/ : { *(.text .text.* .eh_frame .eh_frame.*) }
}
