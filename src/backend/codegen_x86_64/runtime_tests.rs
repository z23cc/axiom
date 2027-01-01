use super::{Item, SsaLowering, SsaType, X86Emitter};
use crate::codegen_ssa_x86_64::emit_ssa_fn_x86_64_obj;
use crate::parser::parse_module;

/// Checks the code of one function. It calls the built-in operations themselves, which the methods of
/// a program become.
fn check_object(function: &str, symbols: &[&str], instructions: &[&[u8]]) {
    let mut module = parse_module(&format!("module probe\n{function}")).unwrap();
    if let Item::Fn(f) = &mut module.items[0] {
        crate::opt::shorthand::unmark_option_reads(&mut f.body);
    }
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected a function");
    };
    let lowering = SsaLowering::new(&module);
    let (mut full, _) = lowering.lower_full(f, &mut 0).unwrap();
    let mut emitter = X86Emitter::new(&module).unwrap();
    emitter.obj_mode = true;
    emitter.emit_full_ssa_fn(&full, None).unwrap();

    let direct = if full.params[0].1 == SsaType::Str {
        // Str.* bypasses scalar CFG lowering. Exercise the direct emitter's pointer ABI.
        let (_, ty, id) = &mut full.params[0];
        *ty = SsaType::Ptr("str".into());
        let param = full.blocks[full.entry]
            .insts
            .iter_mut()
            .find(|inst| inst.id == *id)
            .unwrap();
        param.ty = ty.clone();
        full
    } else {
        lowering.for_codegen(f).unwrap()
    };
    let direct = emit_ssa_fn_x86_64_obj(&direct).unwrap();
    for (path, bytes, calls) in [
        ("direct", direct.bytes, direct.ext_call_patches),
        ("full", emitter.code, emitter.obj_ext_calls),
    ] {
        let names: Vec<_> = calls.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, symbols, "{path}: {function}");
        for (offset, _) in calls {
            assert_eq!(bytes[offset - 1], 0xe8, "{path}: expected CALL rel32");
        }
        let mut rest = bytes.as_slice();
        for &opcode in instructions {
            let at = rest
                .windows(opcode.len())
                .position(|window| window == opcode)
                .unwrap_or_else(|| panic!("{path}: missing {opcode:02x?} in {function}"));
            rest = &rest[at + opcode.len()..];
        }
    }
}

const CALL_REL32: &[u8] = &[0xe8, 0, 0, 0, 0];
const PCMPEQB: &[u8] = &[0x66, 0x0f, 0x74, 0xc1];
const PMOVMSKB: &[u8] = &[0x66, 0x0f, 0xd7, 0xc8];

#[test]
fn map_get_checks_the_full_key_and_keeps_the_runtime_fallback() {
    check_object(
        "fn lookup(m: Map<u64, u64>, k: u64) -> u64 { m.get(k) }",
        &["axiom_map_get", "axiom_map_has"],
        &[PCMPEQB, PMOVMSKB, &[0x48, 0x39, 0x32], CALL_REL32], // cmp [rdx], rsi
    );
}

#[test]
fn find_byte_gets_the_length_before_scanning_with_sse2() {
    check_object(
        "fn scan(s: str, b: u64, pos: u64) -> i64 { Str.find_byte(s, b, pos) }",
        &["axiom_str_len"],
        &[CALL_REL32, PCMPEQB, PMOVMSKB],
    );
}

#[test]
fn parse_u64_at_accumulates_digits_inline() {
    check_object(
        "fn digits(s: str, pos: u64) -> u64 { Str.parse_u64_at(s, pos) }",
        &["axiom_str_len"],
        &[
            CALL_REL32,
            &[0x48, 0x8d, 0x04, 0x80], // 5 * acc
            &[0x48, 0x8d, 0x04, 0x41], // digit + 2 * (5 * acc)
        ],
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn jit_map_get_distinguishes_keys_with_the_same_low_word_and_tag() {
    use crate::codegen_arm64::JitValue;

    // Both keys have low word zero and hash to tag zero, slot zero at capacity 16.
    let module = parse_module(
        "module collision
        fn main() -> u64 {
            let mut m = Map<u64, u64>.new();
            let key = 18266495909888;
            m[0] = 42;
            let missing = m.get_or(key, 0);
            m[key] = 11;
            let collision = m.get_or(key, 0);
            for i in 1..256 { m[i] = i + 1; }
            m[key] = 99;
            let mut sum = missing + collision + m.get_or(key, 0);
            for i in 0..256 { sum += m.get_or(i, 0); }
            sum + m.get_or(5000, 0)
        }",
    )
    .unwrap();
    let result = super::jit_run_x86_64(&module).unwrap();
    assert_eq!(result.ssa_direct_fns, 1);
    assert_eq!(result.value, JitValue::U64(11 + 99 + 42 + 255 * 258 / 2));
}
