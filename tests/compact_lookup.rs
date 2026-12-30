#[path = "support/engines.rs"]
mod engines;
mod support;

fn check_lookups(constructor: &str, ty: &str, first: &str, target: &str, fallback: &str) {
    let source = format!(
        "module compact_lookup
         fn main() -> u64 {{
             let mut v = {constructor};
             v.push({first});
             v.push({target});
             let expected: {ty} = v.get(1);
             let indexed: Option<{ty}> = v.get_opt(1);
             let found: Option<{ty}> = v.find_opt(|x| x == {target});
             if expected != {target} {{ return 1; }}
             if indexed.unwrap_or({fallback}) != expected {{ return 2; }}
             if found.unwrap_or({fallback}) != expected {{ return 3; }}
             if v.get_opt(v.len()).unwrap_or({fallback}) != {fallback} {{ return 4; }}
             if v.find_opt(|x| x < {first}).unwrap_or({fallback}) != {fallback} {{ return 5; }}
             42
         }}"
    );
    support::cli(&source, &["check"], 0);
    engines::runs(&source, engines::ENGINES, "42");
}

#[test]
fn byte_vector_lookups_return_option_u64() {
    check_lookups("Vec.new_u8()", "u64", "1", "255", "300");
}

#[test]
fn float_vector_lookups_return_option_f64() {
    check_lookups("Vec.new_f32()", "f64", "0.5", "3.25", "9.5");
}

#[test]
fn llvm_native_find_opt_preserves_signed_values() {
    let source = r#"module signed_find
fn main() -> u64 {
    let mut v = Vec<i64>.new();
    let first: i64 = 5;
    v.push(first);
    v.push(-1);
    v.push(-3);
    let found: Option<i64> = v.find_opt(|x| x < 0);
    if found.unwrap_or(first) != -1 { return 1; }
    if v.find_opt(|x| x < -3).is_some() { return 2; }
    42
}
"#;
    engines::runs(
        source,
        &[&["build", "--target", "native", "-o", "./program", "--run"]],
        "42",
    );
}
