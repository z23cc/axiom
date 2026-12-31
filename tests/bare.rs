#[path = "support/process.rs"]
mod process;
#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::path::Path;
use std::process::Command;

// Target triple and e_machine in the little-endian ELF64 header.
const TARGETS: [(&str, u16); 3] = [
    ("aarch64-unknown-none", 183),
    ("x86_64-unknown-none", 62),
    ("riscv64-unknown-none", 243),
];

const PROGRAM: &str = r#"module kernel
extern fn bare_volatile_write32(addr: u64, value: u64) -> unit uses { Ffi };
extern fn bare_atomic_load_acquire(addr: u64) -> u64 uses { Ffi };
extern fn barrier() -> unit uses { Ffi } = bare_fence_seqcst;
extern fn bare_irq_save() -> u64 uses { Ffi };
extern fn bare_irq_restore(state: u64) -> unit uses { Ffi };
extern fn bare_bss_pages_512_4096() -> u64 uses { Ffi };
extern fn bare_stack_512_4096() -> u64 uses { Ffi };

fn _start() -> unit uses { Ffi } {
    let state = sanitize(bare_irq_save());
    let pages = sanitize(bare_bss_pages_512_4096());
    let value = sanitize(bare_atomic_load_acquire(pages));
    let stack = sanitize(bare_stack_512_4096());
    bare_volatile_write32(stack, value);
    barrier();
    bare_irq_restore(state);
}
"#;

fn build(source: &str, target: &str, options: &[&str]) -> Result<Vec<u8>, String> {
    let output = temp::temp_path("out");
    let root = output.parent().unwrap();
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command
        .args(["build", "main.ax", "--target", target, "-o", "out"])
        .args(options);
    let (status, stdout, stderr) = process::run(command, root);
    if !status.success() {
        assert!(
            status.code().is_some() && !output.exists(),
            "{status}: {stdout}{stderr}"
        );
        return Err(stderr);
    }
    Ok(fs::read(&output).unwrap())
}

#[test]
fn freestanding_ir_defines_the_entry_and_intrinsics_without_a_host_runtime() {
    for (target, _) in TARGETS {
        let ir = String::from_utf8(build(PROGRAM, target, &["--emit-llvm"]).unwrap()).unwrap();
        assert!(
            ir.contains(&format!("target triple = \"{target}\"")),
            "{ir}"
        );
        for marker in [
            "@_start = alias i64 (), ptr @axiom_fn__start",
            "noredzone",
            "store volatile i32",
            "fence seq_cst",
            "asm sideeffect",
            "zeroinitializer",
            "alloca [512 x i64], align 4096",
        ] {
            assert!(ir.contains(marker), "{target}: missing {marker}\n{ir}");
        }
        assert!(
            ir.lines()
                .any(|line| line.contains("load atomic i64") && line.contains(" acquire")),
            "{ir}"
        );
        for line in ir.lines().map(str::trim) {
            if line.starts_with("declare ") {
                assert!(
                    line.contains("@llvm."),
                    "{target}: unexpected import {line}"
                );
            }
        }
        for hosted in [
            "@main(",
            "@printf(",
            "@malloc(",
            "@axiom_vec_",
            "@axiom_str_",
        ] {
            assert!(!ir.contains(hosted), "{target}: found {hosted}");
        }
    }
}

#[test]
fn freestanding_hooks_call_the_axiom_handlers() {
    let source = r#"module hooks
extern fn bare_alloc(size: u64, align: u64) -> u64 uses { Ffi };
extern fn bare_free(addr: u64, size: u64, align: u64) -> unit uses { Ffi };
fn kernel_alloc(size: u64, align: u64) -> u64 { 4096 }
fn kernel_free(addr: u64, size: u64, align: u64) -> unit {}
fn fault_handler(code: u64) -> unit {}
fn _start() -> unit uses { Ffi } {
    let addr = sanitize(bare_alloc(64, 8));
    bare_free(addr, 64, 8);
}
"#;
    let ir = String::from_utf8(build(source, TARGETS[0].0, &["--emit-llvm"]).unwrap()).unwrap();
    for handler in ["fault_handler", "kernel_alloc", "kernel_free"] {
        let call = format!("call i64 @axiom_fn_{handler}(");
        assert!(ir.contains(&call), "missing {call}\n{ir}");
    }
}

#[test]
fn fault_handler_rejects_preconditions_before_specialization() {
    let source = r#"module hooks
fn fault_handler(code: u64) -> unit requires { code == 0 } {}
fn _start() -> unit {}
"#;
    let Err(error) = build(source, TARGETS[0].0, &["--emit-llvm"]) else {
        panic!("accepted a fault_handler with a precondition");
    };
    assert!(error.contains("fault_handler"), "{error}");
}

#[test]
fn bare_pointer_conversions_and_inline_assembly() {
    let source = r#"module pointers
extern fn bare_ptr(addr: u64) -> Ptr uses { Ffi };
extern fn bare_addr(p: Ptr) -> u64 uses { Ffi };
extern fn bare_asm(code: str) -> unit uses { Ffi };
fn _start() -> unit uses { Ffi } {
    let p = sanitize(bare_ptr(4096));
    bare_asm("nop");
    bare_addr(p);
}
"#;
    let ir = String::from_utf8(build(source, TARGETS[0].0, &["--emit-llvm"]).unwrap()).unwrap();
    for marker in ["inttoptr i64", "ptrtoint ptr", "asm sideeffect", "nop"] {
        assert!(ir.contains(marker), "missing {marker}\n{ir}");
    }
}

#[test]
fn freestanding_ir_rejects_hosted_calls_and_floating_point() {
    for source in [
        "module io\nfn _start() -> unit uses { Console } { Console.print(1); }",
        "module fp\nfn scale(x: f64) -> f64 { x * 2.0 }\nfn _start() -> unit { scale(1.5); }",
    ] {
        let error = build(source, TARGETS[0].0, &["--emit-llvm"]).unwrap_err();
        assert!(error.contains("freestanding"), "{source}: {error}");
    }
}

#[test]
fn bare_naked_is_lowered_as_a_single_assembly_stub() {
    let source = r#"module stub
extern fn bare_naked(code: str) -> unit uses { Ffi };
fn _start() -> unit uses { Ffi } { bare_naked("nop"); }
"#;
    let ir = String::from_utf8(build(source, TARGETS[0].0, &["--emit-llvm"]).unwrap()).unwrap();
    assert!(ir.split_whitespace().any(|word| word == "naked"), "{ir}");
    assert!(ir.contains("asm sideeffect") && ir.contains("nop"), "{ir}");
}

#[test]
fn stack_address_passed_to_recursion_keeps_the_callers_frame() {
    let source = r#"module rec
extern fn bare_stack_1_8() -> u64 uses { Ffi };
extern fn bare_volatile_write64(addr: u64, value: u64) -> unit uses { Ffi };
extern fn bare_volatile_read64(addr: u64) -> u64 uses { Ffi };
fn descend(n: u64, last: u64) -> u64 uses { Ffi } {
    let current = sanitize(bare_stack_1_8());
    bare_volatile_write64(current, n);
    if n == 0 { return sanitize(bare_volatile_read64(last)); }
    return descend(n - 1, current);
}
fn _start() -> unit uses { Ffi } { descend(5, 0); }
"#;
    let ir =
        String::from_utf8(build(source, "x86_64-unknown-none", &["--emit-llvm"]).unwrap()).unwrap();
    let descend = axiom_definition(&ir, "descend");
    assert!(descend.contains("call i64 @axiom_fn_descend("), "{descend}");
    assert!(
        descend.contains(r#""disable-tail-calls"="true""#),
        "{descend}"
    );
}

#[test]
fn returning_naked_stub_keeps_the_following_store_reachable() {
    let source = r#"module returning
extern fn bare_naked(code: str) -> unit uses { Ffi };
extern fn bare_volatile_write64(addr: u64, value: u64) -> unit uses { Ffi };
fn stub() -> unit uses { Ffi } { bare_naked("retq"); }
fn _start() -> unit uses { Ffi } {
    stub();
    bare_volatile_write64(4096, 42);
}
"#;
    let ir =
        String::from_utf8(build(source, "x86_64-unknown-none", &["--emit-llvm"]).unwrap()).unwrap();
    let stub = axiom_definition(&ir, "stub");
    assert!(
        stub.contains("retq") && !stub.contains("unreachable"),
        "{stub}"
    );
    let start = axiom_definition(&ir, "_start");
    let (_, after_call) = start.split_once("call i64 @axiom_fn_stub(").expect(start);
    assert!(
        after_call.contains("call void @bare_volatile_write64("),
        "{start}"
    );
}

fn axiom_definition<'a>(ir: &'a str, name: &str) -> &'a str {
    ir.split_once(&format!("define i64 @axiom_fn_{name}("))
        .and_then(|(_, definition)| definition.split_once("\n}"))
        .map(|(body, _)| body)
        .unwrap_or_else(|| panic!("missing definition of {name}\n{ir}"))
}

#[test]
fn wrong_intrinsic_signatures_fail_before_codegen() {
    for (name, signature, args) in [
        (
            "bare_volatile_write32",
            "(addr: u64, value: i64) -> unit",
            "0, 0",
        ),
        ("bare_atomic_load_acquire", "(addr: u64) -> i64", "0"),
        ("bare_fence_seqcst", "(state: u64) -> unit", "0"),
        ("bare_irq_save", "() -> unit", ""),
        ("bare_irq_restore", "(state: i64) -> unit", "0"),
        ("bare_bss_pages_512_4096", "() -> i64", ""),
        ("bare_stack_512_4096", "() -> i64", ""),
    ] {
        let source = format!(
            "module bad\nextern fn alias{signature} uses {{ Ffi }} = {name};\n\
             fn _start() -> unit uses {{ Ffi }} {{ alias({args}); }}"
        );
        let error = build(&source, TARGETS[0].0, &["--emit-llvm"]).unwrap_err();
        assert!(error.contains(name), "{name}: {error}");
    }
}

#[test]
fn bare_targets_reject_host_execution() {
    for (target, _) in TARGETS {
        let error = build(PROGRAM, target, &["--run"]).unwrap_err();
        assert!(error.contains("--run"), "{target}: {error}");
    }
}

fn has_linker() -> bool {
    if Command::new("ld.lld").arg("--version").output().is_ok() {
        return true;
    }
    let Ok(output) = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
    else {
        return false;
    };
    Path::new(String::from_utf8_lossy(&output.stdout).trim())
        .parent()
        .is_some_and(|dir| dir.join("bin/rust-lld").is_file())
}

fn clang_supports(target: &str) -> bool {
    Command::new("clang")
        .args(["-target", target, "-x", "c", "-c", "-", "-o", "/dev/null"])
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn cross_toolchain_emits_target_elf_objects_and_honors_the_linker_script() {
    let linker = has_linker();
    let script = temp::temp_path("kernel.ld");
    fs::write(
        &script,
        "ENTRY(_start)\nSECTIONS { . = 0x400000; .text : { *(.text*) } }",
    )
    .unwrap();
    for (target, machine) in TARGETS {
        if !clang_supports(target) {
            eprintln!("skipping ELF checks for {target}: clang target unavailable");
            continue;
        }
        let check = |options: &[&str], kind: u16| {
            let elf = build(PROGRAM, target, options).unwrap();
            assert_eq!(&elf[..6], b"\x7fELF\x02\x01", "{target}");
            assert_eq!(elf[16..18], kind.to_le_bytes(), "{target}");
            assert_eq!(elf[18..20], machine.to_le_bytes(), "{target}");
            u64::from_le_bytes(elf[24..32].try_into().unwrap())
        };
        check(&["--object"], 1);
        if linker {
            assert_ne!(check(&[], 2), 0, "{target}: missing default entry");
            let entry = check(&["--linker-script", script.to_str().unwrap()], 2);
            assert!(
                (0x400000..0x401000).contains(&entry),
                "{target}: {entry:#x}"
            );
        }
    }
}

#[test]
fn boot_examples_map_the_entry_rx_and_the_stack_rw() {
    if !has_linker() {
        eprintln!("skipping boot examples: no ELF linker");
        return;
    }
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bare");
    for (target, _) in TARGETS {
        if !clang_supports(target) {
            eprintln!("skipping {target}: clang target unavailable");
            continue;
        }
        let example = examples.join(target.split_once('-').unwrap().0);
        let source = fs::read_to_string(example.with_extension("ax")).unwrap();
        let script = example.with_extension("ld");
        let elf = build(
            &source,
            target,
            &["--linker-script", script.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(&elf[..6], b"\x7fELF\x02\x01", "{target}");

        let word = |offset: usize| u64::from_le_bytes(elf[offset..offset + 8].try_into().unwrap());
        let entry = word(24);
        let phoff = word(32) as usize;
        let phnum = u16::from_le_bytes(elf[56..58].try_into().unwrap()) as usize;
        assert_eq!(elf[54..56], 56u16.to_le_bytes(), "{target}");
        let mut entry_rx = false;
        let mut stack_rw = false;
        for offset in (phoff..phoff + phnum * 56).step_by(56) {
            // Only PT_LOAD segments describe memory mapped by the loader.
            if elf[offset..offset + 4] != 1u32.to_le_bytes() {
                continue;
            }
            let flags = u32::from_le_bytes(elf[offset + 4..offset + 8].try_into().unwrap());
            let addr = word(offset + 16);
            let memsz = word(offset + 40);
            entry_rx |= flags == 5 && (addr..addr + memsz).contains(&entry);
            stack_rw |= flags == 6 && memsz >= 16 * 1024;
        }
        assert!(entry_rx, "{target}: entry {entry:#x} outside RX LOAD");
        assert!(
            stack_rw,
            "{target}: missing 16 KiB RW, non-executable stack LOAD"
        );
    }
}
