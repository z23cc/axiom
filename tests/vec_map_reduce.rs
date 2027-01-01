use crate::engines;
use crate::support;

use axiom::codegen_arm64::compile_to_arm64_jit_words;
use axiom::codegen_x86_64::compile_to_x86_64_jit_bytes;
use axiom::jit_rt::lookup_jit_runtime_symbol;
use axiom::parser::parse_module;
use axiom::stdlib::link_referenced_stdlib;

const SOURCE: &str = r#"module vec_map_reduce
fn reduce(a: Vec<u64>, b: Vec<u64>, n: u64, seed: u64) -> u64 {
    let mut acc = seed;
    for i in 0..n { acc += a[i] ^ b[i]; }
    acc
}
fn main() -> u64 {
    let mut a: Vec<u64> = [];
    let mut b: Vec<u64> = [];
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
    for expr in ["a[i] + b[i]", "a[i] - b[i]", "a[i] ^ b[i +% 1]"] {
        assert_map_reduce(&support::changed(SOURCE, "a[i] ^ b[i]", expr), false);
    }
}

/// `i += 1` and `x += y` read the constant or the value before the variable, and `i = i + 1` after it.
#[test]
fn compound_assignments_vectorize_like_written_out_ones() {
    for (ty, body) in [
        ("u64", "acc +%= i *% 3;"),
        ("u64", "acc -%= (i ^ 3);"),
        ("u64", "acc += a[i];"),
        ("u64", "acc -= a[i];"),
        ("u64", "acc +%= a[i];"),
        ("u64", "acc += (a[i] ^ b[i]);"),
        ("i64", "acc +%= a[i];"),
        ("f64", "acc += (a[i] + b[i] * s);"),
        ("f64", "acc -= (a[i] + b[i] * s);"),
        ("u64", "a[i] += b[i];"),
        ("u64", "a[i] -= b[i];"),
        ("u64", "a[i] +%= b[i];"),
        ("f64", "a[i] += b[i];"),
        ("f64", "a[i] -= b[i];"),
        ("f64", "a[i] += b[i] * s;"),
    ] {
        let one = if ty == "f64" { "1.0" } else { "1" };
        let source = |body: &str, next: &str| {
            format!(
                "module sums
fn work(mut a: Vec<{ty}>, b: Vec<{ty}>, n: u64, s: {ty}) -> {ty} {{
    let mut acc: {ty} = s;
    let mut i: u64 = 0;
    while i < n {{ {body} {next} }}
    acc
}}
fn main() -> u64 {{
    let mut a: Vec<{ty}> = [{one}];
    let b: Vec<{ty}> = [{one}];
    work(mut a, b, 1, {one});
    0
}}"
            )
        };
        let (target, _) = body.split_once(" ").unwrap();
        let (op, value) = body[target.len() + 1..].split_once("= ").unwrap();
        let written_out = format!("{target} = {target} {op} {value}");
        let loops = |source: &str| {
            let mut module = parse_module(source).unwrap();
            link_referenced_stdlib(&mut module);
            let arm = compile_to_arm64_jit_words(&module).unwrap();
            let x86 = compile_to_x86_64_jit_bytes(&module).unwrap();
            (arm.simd_loops_vectorized, x86.simd_loops_vectorized)
        };
        let old = loops(&source(&written_out, "i = i + 1;"));
        assert_ne!(old, (0, 0), "{written_out}");
        assert_eq!(loops(&source(body, "i += 1;")), old, "{body}");
        assert_eq!(loops(&source(body, "i +%= 1;")), old, "{body}");
    }
}

#[test]
fn a_compound_assignment_reads_its_value_before_the_element() {
    for (a, b, start, op, fault) in [
        (3, 9, 0, "+=", "Vec index 3 out of bounds (len=3)"),
        (9, 3, 0, "+=", "Vec index 3 out of bounds (len=3)"),
        // Both reads are wrong in the first turn.
        (3, 5, 6, "+=", "Vec index 6 out of bounds (len=5)"),
        (5, 3, 6, "-=", "Vec index 6 out of bounds (len=3)"),
        (9, 9, 0, "-=", "underflow"),
    ] {
        let source = format!(
            "module order
fn work(mut a: Vec<u64>, b: Vec<u64>, start: u64, n: u64) {{
    let mut i = start;
    while i < n {{ a[i] {op} b[i]; i += 1; }}
}}
fn main() -> u64 {{
    let mut a: Vec<u64> = [];
    let mut b: Vec<u64> = [];
    for i in 0..{a} {{ a.push(7 - i % 8); }}
    for i in 0..{b} {{ b.push(i % 8); }}
    work(mut a, b, {start}, 9);
    0
}}"
        );
        for args in engines::ENGINES {
            let (out, err) = support::cli(&source, args, 1);
            assert!(
                format!("{out}{err}").contains(fault),
                "{args:?}: {source}\n{out}{err}"
            );
        }
    }
}
