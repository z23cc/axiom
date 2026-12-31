use axiom::ast::Item;
use axiom::codegen_ssa_arm64::{SsaArm64Code, emit_ssa_fn_arm64};
use axiom::parser::parse_module;
use axiom::ssa::build_verified_ssa_fn_for_codegen;
use std::fmt::Write;

const PUSH_FP_LR: u32 = 0xa9bf_7bfd;
const POP_FP_LR: u32 = 0xa8c1_7bfd;

fn emit(source: &str, name: &str) -> SsaArm64Code {
    let module = parse_module(source).unwrap();
    let f = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        })
        .unwrap();
    let ssa = build_verified_ssa_fn_for_codegen(f, &module).unwrap();
    let code = emit_ssa_fn_arm64(&ssa).unwrap_or_else(|| panic!("{}", ssa.dump()));
    eprintln!(
        "{name}: words={} spills={} save/restore={:08x?}",
        code.words.len(),
        code.spills_used,
        saves_and_restores(&code)
    );
    code
}

// Checked integer operations also have BL patches for non-returning fault handlers.
fn returning_calls(code: &SsaArm64Code) -> usize {
    code.call_patches
        .iter()
        .filter(|(_, name)| !name.starts_with('!'))
        .count()
}

fn saves_and_restores(code: &SsaArm64Code) -> Vec<u32> {
    // Pre-index STP and post-index LDP of X or D pairs on SP, ignoring Rt and Rt2.
    code.words
        .iter()
        .copied()
        .filter(|w| {
            matches!(
                w & 0xffff_83e0,
                0xa9bf_03e0 | 0xa8c1_03e0 | 0x6dbf_03e0 | 0x6cc1_03e0
            )
        })
        .collect()
}

#[test]
fn nonleaf_only_saves_registers_for_values_live_across_the_call() {
    let source = "module calls
        fn add(x: u64) -> u64 { x + 4 }
        fn addf(x: f64) -> f64 { x + 4.0 }
        fn short(x: u64) -> u64 { add(x + 1) + 2 }
        fn shortf(x: f64) -> f64 { addf(x + 1.0) + 2.0 }
        fn across(x: u64) -> u64 { let y = x + 3; add(x + 1) + y }
        fn acrossf(x: f64) -> f64 { let y = x + 3.0; addf(x + 1.0) + y }";
    let cases = [
        ("short", vec![PUSH_FP_LR, POP_FP_LR]),
        ("shortf", vec![PUSH_FP_LR, POP_FP_LR]),
        // One live value requires one additional X or D pair.
        (
            "across",
            vec![PUSH_FP_LR, 0xa9bf_53f3, 0xa8c1_53f3, POP_FP_LR],
        ),
        (
            "acrossf",
            vec![PUSH_FP_LR, 0x6dbf_27e8, 0x6cc1_27e8, POP_FP_LR],
        ),
    ]
    .map(|(name, expected)| (name, expected, emit(source, name)));
    for (name, expected, code) in cases {
        assert_eq!(returning_calls(&code), 1, "{name}");
        assert_eq!(code.spills_used, 0, "{name}");
        assert_eq!(saves_and_restores(&code), expected, "{name}");
        // Arguments go directly to X0..X7 without a temporary push/pop.
        assert!(
            !code
                .words
                .iter()
                .any(|w| matches!(w & !31, 0xf81f_0fe0 | 0xf841_07e0))
        );
    }
}

const LIVE: u64 = 24;

fn pressure(ty: &str) -> String {
    let suffix = if ty == "f64" { ".0" } else { "" };
    let mut source = String::from("module pressure\n");
    // The leaf occupies the caller-saved registers and spills while the caller's
    // own values are still live. Use different inputs so clobbers change the sum.
    let call = format!("leaf(x + 3{suffix}, v{LIVE})");
    for (signature, start) in [
        (format!("leaf(x: {ty}, y: {ty})"), "y"),
        (format!("caller(x: {ty})"), call.as_str()),
    ] {
        writeln!(source, "fn {signature} -> {ty} {{").unwrap();
        for i in 1..=LIVE {
            writeln!(source, "let v{i} = x * {i}{suffix};").unwrap();
        }
        source.push_str(start);
        for i in 1..=LIVE {
            write!(source, " + v{i}").unwrap();
        }
        source.push_str(" }\n");
    }
    writeln!(source, "fn main() -> {ty} {{ caller(7{suffix}) }}").unwrap();
    source
}

#[test]
fn leaf_spills_use_sp_without_saving_fp_lr() {
    for (ty, code) in ["u64", "f64"].map(|ty| (ty, emit(&pressure(ty), "leaf"))) {
        assert!(returning_calls(&code) == 0 && code.spills_used > 0);
        assert!(!code.words.contains(&PUSH_FP_LR));
        assert!(!code.words.contains(&POP_FP_LR));
        assert!(!code.words.contains(&0x9100_03fd)); // MOV X29, SP

        // LDR/STR unsigned offset with Rn = SP.
        let store = if ty == "u64" {
            0xf900_03e0
        } else {
            0xfd00_03e0
        };
        for op in [store, store | 0x0040_0000] {
            assert!(code.words.iter().any(|w| w & 0xffc0_03e0 == op), "{ty}");
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn live_values_survive_a_spilling_callee_on_arm64() {
    use axiom::codegen_arm64::{JitValue, jit_run_arm64};

    let sum = (1..=LIVE).sum::<u64>();
    let expected = 10 * sum + 7 * LIVE + 7 * sum;
    for (ty, value) in [
        ("u64", JitValue::U64(expected)),
        ("f64", JitValue::F64(expected as f64)),
    ] {
        let source = pressure(ty);
        let caller = emit(&source, "caller");
        assert_eq!(returning_calls(&caller), 1);
        assert!(caller.spills_used > 0);
        let result = jit_run_arm64(&parse_module(&source).unwrap()).unwrap();
        assert_eq!(result.value, value);
        assert_eq!(result.inlined_calls, 0);
        assert!(result.ssa_spills_used >= caller.spills_used);
    }
}
