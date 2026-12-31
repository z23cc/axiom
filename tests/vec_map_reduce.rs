#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::codegen_arm64::compile_to_arm64_jit_words;
use axiom::codegen_x86_64::compile_to_x86_64_jit_bytes;
use axiom::jit_rt::lookup_jit_runtime_symbol;
use axiom::parser::parse_module;

const SOURCE: &str = r#"module vec_map_reduce
fn reduce(a: Vec<u64>, b: Vec<u64>, n: u64, seed: u64) -> u64 {
    let mut acc = seed;
    for i in 0..n { acc += a.get(i) ^ b.get(i); }
    acc
}
fn main() -> u64 {
    let mut a = Vec.new();
    let mut b = Vec.new();
    for i in 0..17 {
        a.push(4294967296 + i * 11);
        b.push(3 + i * 5);
    }
    reduce(a, b, 17, 17)
}
"#;

fn assert_map_reduce(source: &str, expected: bool) {
    let module = parse_module(source).unwrap();
    let (addr, _) = lookup_jit_runtime_symbol("axiom_vec_map_reduce").unwrap();
    // Match the actual JIT call targets. Other vectorized loops also count towards SIMD stats.
    let arm = compile_to_arm64_jit_words(&module).unwrap();
    // MOVZ/MOVK X16 followed by BLR X16.
    let mut call = [
        0xd280_0010,
        0xf2a0_0010,
        0xf2c0_0010,
        0xf2e0_0010,
        0xd63f_0200,
    ];
    for (i, word) in call[..4].iter_mut().enumerate() {
        *word |= ((addr >> (16 * i)) as u32 & 0xffff) << 5;
    }
    let x86 = compile_to_x86_64_jit_bytes(&module).unwrap();
    // MOV R11, imm64 followed by CALL R11.
    let mut bytes = vec![0x49, 0xbb];
    bytes.extend(addr.to_le_bytes());
    bytes.extend([0x41, 0xff, 0xd3]);
    assert_eq!(
        (
            arm.words.windows(call.len()).any(|w| w == call),
            x86.bytes.windows(bytes.len()).any(|w| w == bytes)
        ),
        (expected, expected),
        "(ARM64, x86_64) helper calls: {source}"
    );
}

#[test]
fn checked_xor_sum_calls_map_reduce() {
    assert_map_reduce(SOURCE, true);
}

fn scalar_sum(n: u64) -> u64 {
    (0..n).map(|i| (4294967296 + i * 11) ^ (3 + i * 5)).sum()
}

#[test]
fn checked_xor_sum_preserves_seed_pairs_and_odd_tail() {
    for n in [0, 1, 2, 3, 6, 7, 8, 9, 16, 17] {
        let source = SOURCE.replace("17, 17)", &format!("{n}, 17)"));
        engines::runs(&source, engines::ENGINES, &(17 + scalar_sum(n)).to_string());
    }
}

#[test]
fn checked_xor_sum_faults_in_iteration_order() {
    // The sum first overflows on the odd tail at i=16, before either read at i=17.
    let seed = u64::MAX - scalar_sum(17) + 1;
    let overflow = SOURCE.replace("17, 17)", &format!("18, {seed})"));
    for (source, fault) in [
        (overflow.clone(), "overflow"),
        (
            SOURCE.replace("17, 17)", "18, 17)"),
            "Vec index 17 out of bounds (len=17)",
        ),
        (
            overflow.replace(
                "a.push(4294967296 + i * 11);",
                "if i < 5 { a.push(4294967296 + i * 11); }",
            ),
            "Vec index 5 out of bounds (len=5)",
        ),
        (
            overflow.replace("b.push(3 + i * 5);", "if i < 6 { b.push(3 + i * 5); }"),
            "Vec index 6 out of bounds (len=6)",
        ),
    ] {
        assert_map_reduce(&source, true);
        for args in engines::ENGINES {
            let (out, err) = support::cli(&source, args, 1);
            assert!(format!("{out}{err}").contains(fault), "{args:?} {out}{err}");
        }
    }
}

#[test]
fn checked_maps_and_offset_reads_do_not_use_map_reduce() {
    for expr in [
        "a.get(i) + b.get(i)",
        "a.get(i) - b.get(i)",
        "a.get(i) ^ b.get(i +% 1)",
    ] {
        assert_map_reduce(&SOURCE.replace("a.get(i) ^ b.get(i)", expr), false);
    }
}
