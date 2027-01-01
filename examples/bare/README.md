# Freestanding Axiom

Each example contains the first instructions, stack setup and a call into an
Axiom function. Build from the repository root with a Clang that supports
the chosen target and either ld.lld or the Rust toolchain's rust-lld.

```sh
cargo build --bin axiom
for arch in aarch64 x86_64 riscv64; do
    target/debug/axiom build examples/bare/$arch.ax --target $arch-unknown-none \
        --linker-script examples/bare/$arch.ld -o target/$arch.elf
    llvm-readelf -h -S target/$arch.elf
    llvm-nm -u target/$arch.elf
done
```

Replace the linker script option with `--object` for ELF relocatable output or
`--emit-llvm` for textual IR. With neither option the default linker layout
applies. Defaults are app.o, app.ll and app.elf respectively. The entry is
`fn _start() -> unit`. The ELF symbol `_start` aliases `axiom_fn__start`.
Ordinary functions need a valid stack on entry. Returning from the entry
requires a caller, so keep a boot stub in control after the kernel returns.

These are single-core ELF payloads. They assume a loader that maps the ELF
segments and zeroes BSS. AArch64 expects the virt PL011, RV64 expects the
virt UART and x86-64 expects long mode, identity mapping and a VGA text
buffer. A firmware loader or a boot protocol may require additional setup.
The examples do not install interrupt vectors or initialize a heap.

## Boot under QEMU

With QEMU system emulation, llvm-objcopy and Python 3 installed, run
`python3 examples/bare/qemu.py` from the repository root after building
the CLI. Optionally pass an alternate compiler path. The script uses TCG,
temporary files and no guest networking. It checks for A and R on the two
virt serial ports and reads the VGA bytes for OK through the QEMU monitor.

RV64 runs the ELF as machine-mode firmware with `-bios riscv64.elf`.
On x86-64, QEMU preloads the ELF and SeaBIOS reads a 512-byte boot sector
built from [bios.ax](bios.ax). The sector enables A20, installs page tables,
enters long mode and jumps to 0x100000. Keep this address synchronized with
[x86_64.ld](x86_64.ld). The sector relies on QEMU to load the payload.

## Compiler intrinsics

Declare the operations you use. Each declaration goes through Axiom's normal
FFI checks. The freestanding backend supplies the implementation without
linking libc or libaxiom_rt. A short local name can use a link name.

```axiom
module critical
extern fn pages() -> u64 uses { Ffi } = bare_bss_pages_512_4096;
extern fn bare_irq_save() -> u64 uses { Ffi };
extern fn bare_irq_restore(state: u64) uses { Ffi };
extern fn bare_atomic_store_release(addr: u64, value: u64) uses { Ffi };

fn publish(value: u64) uses { Ffi } {
    let state = sanitize(bare_irq_save());
    let base = sanitize(pages());
    bare_atomic_store_release(base, value);
    bare_irq_restore(state);
}
```

FFI results are tainted. Only sanitize after establishing that the result
is valid for its intended use. The compiler cannot check address validity,
device mappings, alignment, buffer bounds or the lifetime of an escaped address.
All addresses and data words below use u64 unless specified.

* `bare_ptr(addr) -> Ptr` and `bare_addr(p: Ptr) -> u64` convert raw addresses.
  `bare_volatile_read32(addr) -> u64` and `bare_volatile_write32(addr, value)`
  also accept widths 8, 16 and 64 in the name. Use natural alignment.
  Narrow reads zero-extend and writes truncate. Volatile accesses alone
  do not establish CPU ordering. Use `bare_barrier()` for a hardware barrier.
* Aligned 64-bit `bare_atomic_load_ORDER(addr)` supports relaxed, acquire
  and seqcst. `bare_atomic_store_ORDER(addr, value)` supports relaxed, release
  and seqcst. Strong `bare_atomic_cas_ORDER(addr, expected, desired)` returns
  the old word. It supports relaxed, acquire, release, acqrel and seqcst.
  Failure uses the read part of the order. `bare_fence_ORDER()` supports
  these orders except relaxed. Use atomics on ordinary shared memory.
* `bare_irq_save()` masks local IRQs and returns a token. Restore it on every
  exit in reverse nesting order using `bare_irq_restore(token)`. This changes
  only DAIF.I, IF or M-mode mstatus.MIE. Other cores still need synchronization.
  `bare_halt()` executes one WFI or HLT and may return.
* `bare_stack_COUNT_ALIGN() -> u64` reserves uninitialized u64 words per
  call site in the function entry block. Loop iterations reuse that slot.
  It expires on return. `bare_bss_NAME_COUNT_ALIGN() -> u64` gives a persistent
  zeroed array. COUNT and ALIGN are decimal, alignment is a power of two
  from 8 to 4096 bytes. A 4 KiB page uses 512 and 4096.
  `bare_bss_bytes_NAME_COUNT_ALIGN` counts bytes and allows alignment down
  to 1. Use explicit byte offsets for packed layouts. `bare_rodata_NAME_VALUE`
  stores a decimal u64 and `bare_rodata_bytes_NAME_HEX` stores consecutive
  hex byte pairs without a terminator. Each full link name identifies one
  storage object. Read-only storage must never be written.
* `bare_asm(code: str)` takes a literal with no operands. It clobbers memory
  and condition codes. Preserve registers and the stack. For a complete
  assembly stub use `bare_naked(code: str)` as the only statement in a
  parameterless unit function. The stub owns register saves, ABI alignment,
  interrupt return and all control transfers. The entry must never return.
  A naked subroutine called from Axiom must honor the target calling convention. Use plain dollar signs and
  target assembler syntax. Assembly is trusted and unchecked by Axiom.
* Define `fn fault_handler(code: u64) -> unit` to receive runtime faults.
  The default and any returning handler trap. Optional explicit
  `bare_alloc(size, align) -> u64` and `bare_free(addr, size, align)`
  delegate to Axiom functions `kernel_alloc` and `kernel_free` with matching
  signatures. Supply both and initialize the heap before calling them.
  Hooks cannot require preconditions. No automatic container allocation is provided.

Freestanding builds use the integer LLVM path with no red zone and general
registers only (RV64IMAC with LP64 on RISC-V). Hosted operations such as
Console, threads and heap collections are outside this subset. Keep assembly
and any external loader within the same machine constraints.

## Interrupt entry and return

A vector address is an FFI getter bound to a handler in the same module.
For example, the RV64 demo installs the address from this declaration in
`mtvec` in direct mode.

```axiom
extern fn vector() -> u64 uses { Ffi } = bare_interrupt_service;
fn service(frame: u64) uses { Ffi } {
    // Read the cause and acknowledge the device or advance the saved PC.
}
```

The compiler emits the machine entry point `bare_vector_service` and calls
the ordinary Axiom function with a pointer to its saved frame. The handler
must take one read-mode u64 and return unit, with no type parameters,
preconditions or fails clause. The frame is valid only during the call.
Each slot is one 64-bit word. To change the interrupted context, write the
saved slot before returning. Normal calls to the Axiom function use the
ordinary function ABI.

| Entry | Frame in increasing address order | Return |
| --- | --- | --- |
| AArch64 EL1h | x0 through x30, padding, ELR_EL1, SPSR_EL1, ESR_EL1, FAR_EL1 | eret |
| RV64 M-mode | x0 through x31 including original sp at slot 2, mepc, mstatus, mcause, mtval | mret |
| x86-64 long mode | r15 through r8, rdi, rsi, rbp, rbx, rdx, rcx, rax, error code, RIP, CS, RFLAGS, RSP, SS | iretq |

On x86-64 use `bare_exception_NAME` for a vector whose CPU entry pushes an
error code. Its machine entry is `bare_error_vector_NAME`. Other vectors use
`bare_interrupt_NAME`, which supplies a zero in that slot. An incorrect
choice shifts the return frame. On AArch64 use a direct branch from the
appropriate vector slot, preserving all registers. RV64 ECALL leaves mepc
on the instruction, so the example advances it by four.

These are same-privilege, integer-only kernel entries. The interrupted
stack must be writable with space for the frame and the handler. Keep it
16-byte aligned on AArch64 and at least 8-byte aligned on RV64. Leave
interrupts masked during save and restore, including MIE in the saved
mstatus. The kernel supplies the vector table, privilege setup, device
acknowledgement and any separate user/kernel stack switch. The stubs do
not save FP, SIMD or other extended state.

The [interrupt examples](interrupts/) trigger SVC, ECALL, an RV64 machine timer interrupt, INT3 and a
general protection exception. They print only after the interrupted code
resumes with the expected register value. The QEMU script runs these
after each architecture's basic boot check.

## Constrained inline assembly

Use `bare_asm_out` for one 64-bit integer result, or `bare_asm_in` for
unit. Declare the number of input words needed by the module (zero to six).
The first two parameters are string literals. In this x86-64 example the
input and output share RAX and the instruction adds one.

```axiom
extern fn bare_asm_out(code: str, constraints: str, value: u64) -> u64 uses { Ffi };
fn increment(value: u64) -> u64 uses { Ffi } {
    sanitize(bare_asm_out("addq $$1, $0", "={rax},0", value))
}
```

Operands use LLVM numbering, with the output first when present. Use
`$0` through `$6` and escape a literal dollar as `$$`. Constraints are
comma-separated in operand order. Use `r` for a general register or
`{x0}`, `{rax}`, `{a0}` and similar full-width names for fixed registers.
Prefix the output with `=`, or `=&` when written before all inputs
are read. A single input constraint `0` ties it to the output.
List any additional modified registers last, for example `~{x9}`.
The backend includes memory and condition-code clobbers. Stack, frame,
link and reserved platform registers cannot be fixed operands.

The compiler checks the operand count, register names, conflicts and
template references. The assembler checks instruction syntax. Authors
must describe every modified register, write the output on every path
and preserve stack and control flow. The interrupt demos check the
returned value with a constrained addition on each target.

## Struct representation

Put the attribute before the visibility modifier. The LLVM backend
keeps fields in declaration order and uses the target's natural alignment
for C layout. This affects storage, not the function calling convention.
A `u8`, `u16`, `u32`, `i32` or `f32` takes 8 bytes in an Axiom struct, so
the checker refuses one in a struct with `repr`, also inside a nested struct
or an array. It refuses a field of a type parameter for the same reason.
Write a `u64`, `i64` or `f64`, and its 64-bit type in C.

```axiom
#[repr(C)]
pub struct Header { ready: bool, value: u64 }

#[repr(packed)]
struct WireHeader { ready: bool, value: u64 }

#[repr(C, align(4096))]
struct Page { first: u64 }
```

On the three supported 64-bit targets, Header occupies 16 bytes with
value at offset 8. WireHeader occupies 9 bytes with value at offset 1.
Page has 4096-byte alignment and 4096-byte stride, including tail padding.
Explicit alignment must be a power of two between 1 and 4096. It can
increase natural alignment. Packing instead places fields at byte
boundaries. Avoid naturally aligned MMIO or atomic operations at unaligned
offsets. Use nonempty records of fixed-layout scalar or nested record
fields. The freestanding path excludes floating-point operations.

## Fixed-size arrays

```axiom
#[repr(C, align(4096))]
struct PageTable { words: [u64; 512] }

fn updated(index: u64, value: u64) -> u64 {
    let mut root = new PageTable { words: [0; 512] };
    root.words[index] = value;
    root.words[index]
}
```

Use a positive integer literal for the length, up to 4096. The element
type may also be a struct or a generic type parameter. A list such as
`let flags: [bool; 2] = [true, false];` must match the specified length.
A repeated initializer evaluates its expression once. An unannotated
list retains its existing vector semantics when no array type is expected.

Arrays have inline value storage. An array of 512 u64 words occupies
4096 bytes, and the enclosing representation above aligns it to a page.
Use `.len()` to read the count. Out-of-range integer literals are rejected
at compile time. Dynamic u64 indices are checked before access. The current
lowering uses a field per element and a balanced decision tree for dynamic
indices, so generated code size grows with the length. Budget stack space
for temporary copies as well as the final value.
