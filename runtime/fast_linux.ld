/* Keep the payload in its own final executable PT_LOAD, after writable data. */
SECTIONS {
    .axiom ALIGN(4096) : { KEEP(*(.axiom)) }
    /* Strip debug data only. Zig's strip flag also removes the symbol table. */
    /DISCARD/ : { *(.debug*) }
} INSERT AFTER .bss;
