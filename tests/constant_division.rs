#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use crate::support;

use axiom::ast::Item;
use axiom::codegen_ssa_arm64::emit_ssa_fn_arm64_obj;
use axiom::codegen_ssa_x86_64::emit_ssa_fn_x86_64_obj;
use axiom::parser::parse_module;
use axiom::ssa::build_verified_ssa_fn_for_codegen;
use std::fmt::Write;

const HIGH: u64 = 1 << 63;
const DIVISORS: &[u64] = &[
    1,
    2,
    1 << 32,
    HIGH,
    7,
    997,
    HIGH - 1,
    HIGH + 1,
    0x8000_00f1_f748_d231,
    u64::MAX,
];

fn x86_divides(mut code: &[u8]) -> bool {
    // The direct emitter uses MOVABS for full-width divisors and reciprocals.
    // The bytes of XOR EDX, EDX / DIV RCX can occur inside one of those.
    while !code.is_empty() {
        match code {
            [0x48 | 0x49, 0xb8..=0xbf, ..] => code = &code[10..],
            [0x31, 0xd2, 0x48, 0xf7, 0xf1, ..] => return true,
            _ => code = &code[1..],
        }
    }
    false
}

#[test]
fn direct_ssa_replaces_unsigned_constant_division_and_remainder() {
    for op in ["/", "%"] {
        for d in std::iter::once("y".to_owned()).chain(DIVISORS.iter().map(u64::to_string)) {
            let src = format!("module probe\nfn f(x: u64, y: u64) -> u64 {{ x {op} {d} }}");
            let module = parse_module(&src).unwrap();
            let Item::Fn(f) = &module.items[0] else {
                panic!("{src}")
            };
            let ssa = build_verified_ssa_fn_for_codegen(f, &module).unwrap();
            let arm = emit_ssa_fn_arm64_obj(&ssa).unwrap();
            let x86 = emit_ssa_fn_x86_64_obj(&ssa).unwrap();
            // UDIV Xd, Xn, Xm with the three register fields masked out.
            let udiv = arm.words.iter().any(|w| w & 0xffe0_fc00 == 0x9ac0_0800);
            assert_eq!(udiv, d == "y", "arm64: {src}");
            assert_eq!(x86_divides(&x86.bytes), d == "y", "x86_64: {src}");
        }
    }
}

const FAST: &[&str] = &["build", "--fast", "-o", "./app", "--run"];
const JIT: &[&str] = &["run", "--jit"];

#[test]
fn unsigned_constant_quotients_and_remainders_match_rust() {
    let mut source = String::from("module division\n");
    let mut main =
        String::from("fn main() -> u64 { let mut v = Vec.new(); let mut bad: u64 = 0;\n");
    let mut index = 0;
    for (k, &d) in DIVISORS.iter().enumerate() {
        writeln!(
            source,
            "fn probe{k}(x: u64, q: u64, r: u64) -> u64 {{
            ((x / {d}) ^ q) | ((x % {d}) ^ r)
        }}"
        )
        .unwrap();
        let last = u64::MAX / d * d;
        // Read x from a vector so even an inlined probe has a runtime dividend.
        for x in [
            0,
            1,
            d - 1,
            d,
            d.saturating_add(1),
            HIGH - 1,
            HIGH,
            HIGH + 1,
            last - 1,
            last,
            u64::MAX - 1,
            u64::MAX,
        ] {
            writeln!(
                main,
                "v.push({x}); bad = bad | probe{k}(v.get({index}), {}, {});",
                x / d,
                x % d
            )
            .unwrap();
            index += 1;
        }
    }
    source.push_str(&main);
    source.push_str("bad }");
    for (args, marker) in [(JIT, "JIT"), (FAST, "Built Direct")] {
        let (out, err) = support::cli(&source, args, 0);
        assert!(
            out.contains(marker) && out.trim_end().ends_with(" 0"),
            "{args:?}: {out} {err}"
        );
    }
}

#[test]
fn literal_zero_divisor_keeps_the_runtime_fault() {
    for op in ["/", "%"] {
        let source = format!(
            "module zero
            fn f(x: u64) -> u64 {{ x {op} 0 }}
            fn main() -> u64 {{ let mut v = Vec.new(); v.push(1); f(v.get(0)) }}"
        );
        for (args, status) in [(JIT, 1), (FAST, 101)] {
            let (out, err) = support::cli(&source, args, status);
            assert!(
                format!("{out}{err}").contains("division by zero"),
                "{op} {args:?}: {out} {err}"
            );
        }
    }
}
