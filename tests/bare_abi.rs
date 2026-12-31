#[path = "support/process.rs"]
mod process;
#[path = "support/temp.rs"]
mod temp;

use std::fs;
use std::process::Command;

const X86: &str = "x86_64-unknown-none";
const ARM: &str = "aarch64-unknown-none";
const RV: &str = "riscv64-unknown-none";

fn build(source: &str, target: &str, mode: &str) -> Result<Vec<u8>, String> {
    let output = temp::temp_path("out");
    let root = output.parent().unwrap();
    fs::write(root.join("main.ax"), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["build", "main.ax", "--target", target, mode, "-o", "out"]);
    let (status, stdout, stderr) = process::run(command, root);
    if !status.success() {
        assert!(
            status.code().is_some() && !output.exists(),
            "{target}: {status}: {stdout}{stderr}"
        );
        return Err(stderr);
    }
    Ok(fs::read(&output).unwrap())
}

fn ir_and_object(source: &str, target: &str) -> String {
    let ir = String::from_utf8(build(source, target, "--emit-llvm").unwrap()).unwrap();
    if Command::new("clang")
        .args(["-target", target, "-x", "c", "-c", "-", "-o", "/dev/null"])
        .output()
        .is_ok_and(|out| out.status.success())
    {
        let object = build(source, target, "--object").unwrap();
        assert_eq!(&object[..6], b"\x7fELF\x02\x01", "{target}");
        assert_eq!(&object[16..18], &1u16.to_le_bytes(), "{target}");
    } else {
        eprintln!("skipping object check for {target}: clang target unavailable");
    }
    ir
}

fn rejected(source: &str, target: &str, name: &str) {
    let error = build(source, target, "--emit-llvm").unwrap_err();
    assert!(
        error.contains(name) && !error.contains("unsupported freestanding extern"),
        "{target}: {source}\n{error}"
    );
}

#[test]
fn constrained_asm_passes_the_output_to_the_next_instruction() {
    for (target, code, constraints, consume, clobber) in [
        (X86, "addq $$1, $0", "={rax},0", "movq $0, %rcx", "rcx"),
        (ARM, "add $0, $1, #1", "=&r,r", "mov x1, $0", "x1"),
        (RV, "addi $0, $1, 1", "={x10},r", "mv a1, $0", "x11"),
    ] {
        let source = format!(
            r#"module operands
extern fn increment(code: str, constraints: str, x: u64) -> u64 uses {{ Ffi }} = bare_asm_out;
extern fn bare_asm_in(code: str, constraints: str, x: u64) -> unit uses {{ Ffi }};
fn _start() -> unit uses {{ Ffi }} {{
    let value = sanitize(increment("{code}", "{constraints},~{{cc}},~{{memory}}", 41));
    bare_asm_in("{consume}", "r,~{{{clobber}}}", value);
}}
"#
        );
        let ir = ir_and_object(&source, target);
        let output = format!(
            r#" = call i64 asm sideeffect "{code}", "{constraints},~{{cc}},~{{memory}}"(i64 41)"#
        );
        let (prefix, rest) = ir
            .split_once(&output)
            .unwrap_or_else(|| panic!("{target}: {ir}"));
        let result = prefix.lines().last().unwrap().trim();
        let input = format!(
            r#"call void asm sideeffect "{consume}", "r,~{{{clobber}}},~{{memory}},~{{cc}}"(i64 {result})"#
        );
        assert!(rest.contains(&input), "{target}: {ir}");
    }
}

#[test]
fn constrained_asm_rejects_mismatched_ffi_signatures() {
    for (name, ty, ret, constraints) in [
        ("bare_asm_in", "u64", "u64", "r"),
        ("bare_asm_out", "u64", "unit", "=r,0"),
        ("bare_asm_out", "i64", "u64", "=r,0"),
    ] {
        let source = format!(
            r#"module operands
extern fn instruction(code: str, constraints: str, x: {ty}) -> {ret} uses {{ Ffi }} = {name};
fn _start() -> unit uses {{ Ffi }} {{ instruction("nop", "{constraints}", 41); }}
"#
        );
        rejected(&source, X86, name);
    }
}

#[test]
fn constrained_asm_rejects_invalid_operands_before_assembly() {
    for (code, constraints) in [
        ("movq $2, $0", "=r,r"),
        ("movq $1, $0", "=r"),
        ("movq $1, $0", "=r,z"),
        ("movq $1, $0", "={rax},{rax}"),
        ("movq $1, $0", "=r,{rsp}"),
        ("movq $1, $0", "=r,{x10}"),
    ] {
        let source = format!(
            r#"module operands
extern fn bare_asm_out(code: str, constraints: str, x: u64) -> u64 uses {{ Ffi }};
fn _start() -> unit uses {{ Ffi }} {{ bare_asm_out("{code}", "{constraints}", 41); }}
"#
        );
        rejected(&source, X86, "bare_asm_out");
    }
}

const VECTOR: &str = r#"module vectors
extern fn vector() -> u64 uses { Ffi } = bare_interrupt_tick;
extern fn bare_volatile_write64(addr: u64, value: u64) -> unit uses { Ffi };
fn tick(frame: u64) -> unit uses { Ffi } { bare_volatile_write64(4096, frame); }
fn _start() -> unit uses { Ffi } { bare_volatile_write64(8192, sanitize(vector())); }
"#;

fn vector_stub<'a>(ir: &'a str, getter: &str, vector: &str) -> &'a str {
    let body = |symbol: &str| {
        ir.split_once(&format!("@{symbol}()"))
            .and_then(|(_, body)| body.split_once("\n}"))
            .unwrap_or_else(|| panic!("missing {symbol}: {ir}"))
            .0
    };
    let address = format!("ptr @{vector} to i64");
    let getter = body(getter);
    assert!(
        getter
            .lines()
            .any(|line| line.contains("ptrtoint") && line.contains(&address))
            && getter.contains("ret i64"),
        "{getter}"
    );
    let stub = body(vector);
    assert!(
        stub.contains("naked") && stub.contains("asm sideeffect"),
        "{stub}"
    );
    stub
}

#[test]
fn interrupt_getters_address_naked_stubs_that_call_the_handler_and_return() {
    for (target, sequence) in [
        (
            X86,
            [
                "pushq $$0",
                "movq %rsp, %rdi",
                "callq axiom_fn_tick",
                "addq $$8, %rsp",
                "iretq",
            ],
        ),
        (
            ARM,
            [
                "mrs x0, elr_el1",
                "mov x0, sp",
                "bl axiom_fn_tick",
                "msr elr_el1, x0",
                "eret",
            ],
        ),
        (
            RV,
            [
                "csrr t0, mepc",
                "mv a0, sp",
                "call axiom_fn_tick",
                "csrw mepc, t0",
                "mret",
            ],
        ),
    ] {
        let ir = ir_and_object(VECTOR, target);
        assert!(ir.contains("define i64 @axiom_fn_tick(i64 "), "{ir}");
        let stub = vector_stub(&ir, "bare_interrupt_tick", "bare_vector_tick");
        let mut tail = stub;
        for marker in sequence {
            tail = tail
                .split_once(marker)
                .unwrap_or_else(|| panic!("{target}: missing {marker} in {stub}"))
                .1;
        }
    }
}

#[test]
fn x86_exception_consumes_the_cpu_error_code_without_pushing_another() {
    let source = VECTOR.replace("bare_interrupt_tick", "bare_exception_tick");
    let ir = ir_and_object(&source, X86);
    let stub = vector_stub(&ir, "bare_exception_tick", "bare_error_vector_tick");
    assert!(!stub.contains("pushq $$0"), "{stub}");
    for marker in ["callq axiom_fn_tick", "addq $$8, %rsp", "iretq"] {
        assert!(stub.contains(marker), "missing {marker}: {stub}");
    }
    for target in [ARM, RV] {
        rejected(&source, target, "bare_exception");
    }
}

#[test]
fn interrupt_rejects_invalid_getters_and_handlers() {
    let wrong_args = VECTOR
        .replace("vector() ->", "vector(x: u64) ->")
        .replace("sanitize(vector())", "sanitize(vector(1))");
    rejected(&wrong_args, X86, "bare_interrupt_tick");
    let handler = VECTOR
        .lines()
        .find(|line| line.starts_with("fn tick("))
        .unwrap();
    for invalid in [
        "",
        "fn tick() -> unit {}",
        "fn tick(frame: i64) -> unit {}",
        "fn tick(frame: u64) -> u64 { frame }",
        "fn tick(frame: u64) -> unit requires { frame == 0 } {}",
    ] {
        rejected(&VECTOR.replace(handler, invalid), X86, "tick");
    }
}
