//! Every tool that writes Axiom code writes only new spellings.

use axiom::ai::syntax_fix::respell;
use axiom::diff_fuzz::generate_stress_program;
use axiom::ownership_fuzz::generate_ownership_program;

/// Panics if `code` has an old spelling. A module line is added to a part of a program.
fn assert_new(what: &str, code: &str) {
    let text = if code.contains("module ") {
        code.to_string()
    } else {
        format!("module part\n{code}")
    };
    let new = respell(&text).unwrap_or_else(|e| panic!("{what}: {e:?}\n{text}"));
    assert!(
        new.applied.is_empty() && new.left.is_empty(),
        "{what}: {:?} {:?}\n{text}",
        new.applied,
        new.left
    );
    // No rule of the parser knows these yet, because they need types.
    for old in [
        "Str.len(",
        "Str.eq(",
        "Str.concat(",
        "Str.join(",
        "Str.byte_at(",
        "Str.slice(",
        ".view()",
        "Vec.new",
        "> .new()",
        "Option<u64>.",
    ] {
        assert!(!text.contains(old), "{what} has `{old}`:\n{text}");
    }
}

#[test]
fn fuzzers_write_new_spellings() {
    for idx in 0..64 {
        let (family, code) = generate_stress_program(idx, 7 + idx as u64);
        assert_new(family, &code);
        let (family, code) = generate_ownership_program(idx, 7 + idx as u64);
        assert_new(family, &code);
    }
}
