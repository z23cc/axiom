//! Translation validation for one exported u64 function, optionally with a tail conditional.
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
        "pub fn half(x: u64) -> u64 { x / 2 }",
        "pub fn mask(x: u64) -> u64 { x % 256 }",
        "pub fn third(x: u64) -> u64 { x / 3 }",
        "pub fn high(x: u64) -> u64 { x ^ 9223372036854775808 }",
        "pub fn wrap(x: u64) -> u64 { (x +% 18446744073709551615) -% 7 }",
        "pub fn shift(x: u64, y: u64) -> u64 { (x << y) | (x >> (64 -% y)) }",
        "pub fn quotient(x: u64, y: u64) -> u64 { x / y }",
        "pub fn remainder(x: u64, y: u64) -> u64 { x % y }",
        "pub fn reuse(x: u64, y: u64) -> u64 { let z: u64 = x +% y; z *% z }",
        "pub fn merge(x: u64, y: u64, z: u64) -> u64 { ((x & 255) *% y) +% z }",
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
    let mut t = Translation::compile("module tv\npub fn half(x: u64) -> u64 { x / 2 }").unwrap();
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
    let mut t = Translation::compile("module tv\npub fn rem(x: u64) -> u64 { 0 % x }").unwrap();
    assert_eq!(t.validate().unwrap(), Verdict::Equivalent);
    // Both functions return 0 for every nonzero input.
    t.bytes = Translation::compile("module tv\npub fn rem(x: u64) -> u64 { 0 }")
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
        "pub fn f(x: u64) -> u64 { x + 1 }",
        "pub fn f(x: i64) -> i64 { x }",
        "pub fn f(x: u64) -> u64 requires { x > 0 } { x }",
        "pub fn f(x: u64) -> u64 { if x == 0 { 1 } else { if x < 3 { 2 } else { x } } }",
        "pub fn f(x: u64) -> u64 { if x == 0 { let y: u64 = 1; y } else { x } }",
        "pub fn f(x: u64) -> u64 { if x == 0 { 0 } else { x + 1 } }",
        "pub fn f(x: u64) -> u64 { let mut y: u64 = x; y }",
    ] {
        assert!(
            Translation::compile(&format!("module tv\n{function}")).is_err(),
            "{function}"
        );
    }
    let mut t = Translation::compile("module tv\npub fn f(x: u64) -> u64 { x }").unwrap();
    assert!(wasm::encode(&t.bytes, "other", 1).is_err());
    assert!(wasm::encode(&t.bytes, "f", 2).is_err());
    for end in 0..t.bytes.len() {
        assert!(wasm::encode(&t.bytes[..end], "f", 1).is_err());
    }
    assert!(t.bytes.ends_with(&[0x20, 0, 0x0b]));
    let get = t.bytes.len() - 3;
    t.bytes[get] = 0x10; // call clock_now
    assert!(
        t.validate()
            .unwrap_err()
            .contains("unsupported Wasm opcode")
    );
}

const GUARDED: &str = "if y == 0 { 0 } else { x / y }";
const EAGER: &str = "let t: u64 = x / y; if y == 0 { 0 } else { t }";
const PARTIAL: &str = "if x == 0 { 0 } else { 0 % y }";

fn conditional(body: &str) -> Translation {
    Translation::compile(&format!(
        "module tv\npub fn f(x: u64, y: u64) -> u64 {{ {body} }}"
    ))
    .unwrap()
}

#[test]
fn conditionals_agree_on_values_and_trapping_paths() {
    for (case, body) in [
        ("minimum", "if x < y { x } else { y }"),
        ("maximum", "if x > y { x } else { y }"),
        ("at_most", "if x <= y { 1 } else { 2 }"),
        ("at_least", "if x >= y { 1 } else { 2 }"),
        ("guarded_division", GUARDED),
        ("guarded_remainder", "if y != 0 { x % y } else { 42 }"),
        ("partial", PARTIAL),
        ("eager", EAGER),
    ] {
        let t = conditional(body);
        assert_eq!(t.validate().unwrap(), Verdict::Equivalent, "{case}");
        println!(
            "{case}: UNSAT, 128 input bits, {} Wasm bytes",
            t.bytes.len()
        );
    }
}

fn witness(t: &Translation, case: &str) -> String {
    let Verdict::Counterexample(model) = t.validate().unwrap() else {
        panic!("{case} passed validation");
    };
    println!("{case}: SAT {model}");
    model
}

#[test]
fn reversing_select_operands_changes_the_value() {
    let mut t = conditional("if x < y { x } else { y }");
    assert!(
        t.bytes
            .ends_with(&[0x20, 0, 0x20, 1, 0x20, 0, 0x20, 1, 0x54, 0x1b, 0x0b])
    );
    let end = t.bytes.len();
    t.bytes.swap(end - 10, end - 8);
    let model = witness(&t, "reversed select");
    assert!(model.contains("src_trap false") && model.contains("dst_trap false"));
    let value = |name: &str| {
        let digits = model.split_once(&format!("{name} #x")).unwrap().1;
        u64::from_str_radix(&digits[..16], 16).unwrap()
    };
    assert_eq!(value("src_value"), value("x0").min(value("x1")));
    assert_eq!(value("dst_value"), value("x0").max(value("x1")));
    assert_ne!(value("x0"), value("x1"));
}

fn branch_targets(t: &Translation) -> usize {
    let pattern = [
        0x04, 0x40, 0x41, 1, 0x21, 2, 0x0c, 2, 0x05, 0x41, 2, 0x21, 2, 0x0c, 2, 0x0b, 0x0b,
    ];
    let mut hits = t
        .bytes
        .windows(pattern.len())
        .enumerate()
        .filter(|(_, w)| *w == pattern);
    let start = hits.next().unwrap().0;
    assert!(hits.next().is_none());
    start
}

#[test]
fn swapping_dispatch_targets_changes_only_the_trapping_path() {
    let mut t = conditional(PARTIAL);
    let start = branch_targets(&t);
    t.bytes.swap(start + 3, start + 10);
    let model = witness(&t, "swapped branch destinations");
    assert!(model.contains("x1 #x0000000000000000"));
    assert_ne!(
        model.contains("src_trap true"),
        model.contains("dst_trap true")
    );
}

#[test]
fn division_hoisted_before_the_guard_is_observable() {
    let mut t = conditional(GUARDED);
    t.bytes = conditional(EAGER).bytes;
    let model = witness(&t, "early division");
    assert!(model.contains("x1 #x0000000000000000"));
    assert!(model.contains("src_trap false") && model.contains("dst_trap true"));
}

#[test]
fn reject_invalid_dispatch_and_ill_typed_select() {
    let mut t = conditional(GUARDED);
    let start = branch_targets(&t);
    for (offset, replacement) in [(3, 0), (7, 1), (10, 1)] {
        let old = std::mem::replace(&mut t.bytes[start + offset], replacement);
        assert!(t.validate().is_err());
        t.bytes[start + offset] = old;
    }
    let mut t = conditional("if x < y { x } else { y }");
    let compare = t.bytes.len() - 3;
    assert_eq!(t.bytes[compare], 0x54);
    t.bytes[compare] = 0x7c;
    assert!(
        t.validate()
            .unwrap_err()
            .contains("expected i32 select condition")
    );
}
