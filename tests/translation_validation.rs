//! Translation validation for one exported u64 function. See docs/translation-validation.md.
#[path = "translation_validation/smt.rs"]
mod smt;
#[path = "translation_validation/source.rs"]
mod source;
#[path = "translation_validation/wasm.rs"]
mod wasm;

use axiom::{ast::Item, check::check_module, codegen_wasm::emit_wasm_module, parser::parse_module};
use smt::Verdict;

struct Translation {
    name: String,
    arity: usize,
    source: String,
    bytes: Vec<u8>,
}

impl Translation {
    fn compile(text: &str) -> Result<Self, String> {
        let module = parse_module(text).map_err(|e| e.message)?;
        let [Item::Fn(f)] = module.items.as_slice() else {
            return Err("expected a single function".into());
        };
        if !module.imports.is_empty() {
            return Err("imports are unsupported".into());
        }
        let check = check_module(&module);
        if check.has_errors() || check.stopped || !check.holes.is_empty() {
            return Err(format!(
                "incomplete or ill-typed input: {:?}",
                check.diagnostics
            ));
        }
        let source = source::encode(f)?;
        let emitted = emit_wasm_module(&module, &Default::default())?;
        Ok(Self {
            name: f.name.clone(),
            arity: f.params.len(),
            source,
            bytes: emitted.bytes,
        })
    }

    fn validate(&self) -> Result<Verdict, String> {
        let target = wasm::encode(&self.bytes, &self.name, self.arity)?;
        smt::compare(self.arity, &self.source, &target)
    }
}

#[test]
fn all_inputs_agree_for_each_compiled_export() {
    for function in [
        "fn half(x: u64) -> u64 { x / 2 }",
        "fn mask(x: u64) -> u64 { x % 256 }",
        "fn third(x: u64) -> u64 { x / 3 }",
        "fn high(x: u64) -> u64 { x ^ 9223372036854775808 }",
        "fn wrap(x: u64) -> u64 { (x +% 18446744073709551615) -% 7 }",
        "fn shift(x: u64, y: u64) -> u64 { (x << y) | (x >> (64 -% y)) }",
        "fn quotient(x: u64, y: u64) -> u64 { x / y }",
        "fn remainder(x: u64, y: u64) -> u64 { x % y }",
        "fn reuse(x: u64, y: u64) -> u64 { let z: u64 = x +% y; z *% z }",
        "fn merge(x: u64, y: u64, z: u64) -> u64 { ((x & 255) *% y) +% z }",
    ] {
        let t = Translation::compile(&format!("module tv\n{function}"))
            .unwrap_or_else(|e| panic!("{function}: {e}"));
        let verdict = t.validate().unwrap_or_else(|e| panic!("{function}: {e}"));
        assert_eq!(verdict, Verdict::Equivalent, "{function}");
        println!(
            "{}: UNSAT, {} input bits, {} Wasm bytes",
            t.name,
            64 * t.arity,
            t.bytes.len()
        );
    }
}

#[test]
fn changing_the_emitted_shift_signedness_has_a_counterexample() {
    let mut t = Translation::compile("module tv\nfn half(x: u64) -> u64 { x / 2 }").unwrap();
    // Match the complete instruction stream before changing shr_u to shr_s.
    assert!(t.bytes.ends_with(&[0, 0x20, 0, 0x42, 1, 0x88, 0x0b]));
    let shift = t.bytes.len() - 2;
    t.bytes[shift] = 0x87;
    let Verdict::Counterexample(model) = t.validate().unwrap() else {
        panic!("signed shift passed validation");
    };
    println!("signed shift: SAT {model}");
    let input = model.split_once("x0 #x").unwrap().1;
    let x = u64::from_str_radix(&input[..16], 16).unwrap();
    assert_ne!(x / 2, ((x as i64) >> 1) as u64);
}

#[test]
fn equal_values_cannot_hide_a_missing_zero_divisor_trap() {
    let mut t = Translation::compile("module tv\nfn rem(x: u64) -> u64 { 0 % x }").unwrap();
    assert_eq!(t.validate().unwrap(), Verdict::Equivalent);
    // Both functions return 0 for every nonzero input.
    t.bytes = Translation::compile("module tv\nfn rem(x: u64) -> u64 { 0 }")
        .unwrap()
        .bytes;
    let Verdict::Counterexample(model) = t.validate().unwrap() else {
        panic!("missing trap passed validation");
    };
    println!("missing trap: SAT {model}");
    assert!(model.contains("x0 #x0000000000000000"));
    assert!(model.contains("src_trap true") && model.contains("dst_trap false"));
}

#[test]
fn reject_out_of_scope_sources_and_targets() {
    for function in [
        "fn f(x: u64) -> u64 { x + 1 }",
        "fn f(x: i64) -> i64 { x }",
        "fn f(x: u64) -> u64 requires { x > 0 } { x }",
        "fn f(x: u64) -> u64 { if x == 0 { 1 } else { x } }",
        "fn f(x: u64) -> u64 { let mut y: u64 = x; y }",
    ] {
        assert!(
            Translation::compile(&format!("module tv\n{function}")).is_err(),
            "{function}"
        );
    }
    let mut t = Translation::compile("module tv\nfn f(x: u64) -> u64 { x }").unwrap();
    assert!(wasm::encode(&t.bytes, "other", 1).is_err());
    assert!(wasm::encode(&t.bytes, "f", 2).is_err());
    for end in 0..t.bytes.len() {
        assert!(wasm::encode(&t.bytes[..end], "f", 1).is_err());
    }
    assert!(t.bytes.ends_with(&[0x20, 0, 0x0b]));
    let get = t.bytes.len() - 3;
    t.bytes[get] = 0x10; // call clock_now
    assert!(t
        .validate()
        .unwrap_err()
        .contains("unsupported Wasm opcode"));
}
