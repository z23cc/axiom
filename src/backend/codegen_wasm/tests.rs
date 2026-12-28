use super::*;
use crate::parser::parse_module;

#[test]
fn signed_leb_preserves_values_at_the_sign_bit_boundary() {
    for (value, expected) in [
        (-65, &[0xbf, 0x7f][..]),
        (-64, &[0x40]),
        (63, &[0x3f]),
        (64, &[0xc0, 0x00]),
    ] {
        let mut bytes = Vec::new();
        write_i64_sleb(&mut bytes, value);
        assert_eq!(bytes, expected, "value {value}");
    }
}

#[test]
fn division_opcode_follows_parameter_signedness() {
    for (ty, opcode) in [("i64", 0x7f), ("u64", 0x80)] {
        let module = parse_module(&format!(
            "module arithmetic fn half(x: {ty}) -> {ty} {{ x / 2 }}"
        ))
        .unwrap();
        let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
        // local.get 0, i64.const 2, i64.div_s or i64.div_u, end
        assert!(
            wasm.bytes.ends_with(&[0x20, 0, 0x42, 2, opcode, 0x0b]),
            "{ty}"
        );
    }
}

#[test]
fn unsupported_string_signatures_are_excluded_from_exports() {
    let module = parse_module(
        "module exports
        fn echo(x: str) -> str { x }
        fn id(x: u64) -> u64 { x }",
    )
    .unwrap();
    let wasm = emit_wasm_module(&module, &BTreeMap::new()).unwrap();
    assert_eq!(wasm.exported_fns, ["id"]);
}
