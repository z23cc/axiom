//! A map has keys that every engine can compare, and only keys of its own type.
#[path = "support/engines.rs"]
mod engines;
mod support;
use axiom::superopt::apply_diagnostic_patches;
use engines::{ALL, ENGINES};

const DECLS: &str = "module m
struct K { a: u64, b: u64 }
enum C { R, G }
type F = f64;
struct Box<T> { m: Map<T, u64> }
struct S { m: Map<u64, u64> }";

fn runs(body: &str, value: &str) {
    engines::runs(&program(body), ENGINES, value);
}

fn program(body: &str) -> String {
    format!("{DECLS}\nfn main() -> u64 {{ {body} }}")
}

#[test]
fn a_key_that_an_engine_cannot_compare_is_refused() {
    for key in [
        "f64",
        "f32",
        "F",
        "K",
        "C",
        "Vec<u64>",
        "Map<u64, u64>",
        "str | u64",
        "Tainted<f64>",
    ] {
        for body in [
            format!("let mut v = Map<{key}, u64>.new(); v.len()"),
            format!("let mut v: Map<{key}, u64> = Map.new(); v.len()"),
        ] {
            let out = engines::refused(&program(&body), "UNSUPPORTED_MAP_KEY");
            assert!(out.contains("the keys of a Map cannot"), "{body}\n{out}");
        }
    }
    for items in [
        "fn f<T>(a: T) -> u64 { let mut v = Map<T, u64>.new(); v.set(a, 5); v.len() }
         fn main() -> u64 { f(1) + f(1.5) }",
        "fn main() -> u64 { let b = Box<f64> { m: Map.new() }; b.m.len() }",
        "fn f() -> Map<f64, u64> { Map.new() }
         fn main() -> u64 { f().len() }",
    ] {
        engines::refused(&format!("{DECLS}\n{items}"), "UNSUPPORTED_MAP_KEY");
    }
}

#[test]
fn an_untyped_map_is_not_a_map_of_strings() {
    let source = program(
        "let mut v: Map<str, u64> = Map.new();
         v.set(\"a\", 7); v.set(\"b\", 9); v.len() * 100 + v[\"a\"]",
    );
    let out = engines::refused(&source, "UNSUPPORTED_MAP_KEY");
    assert!(out.contains("write `Map<str,u64>.new()`"), "{out}");
    let fixed = apply_diagnostic_patches(&source).unwrap();
    assert_eq!(fixed.remaining_errors, 0, "{}", fixed.patched_source);
    engines::runs(&fixed.patched_source, ENGINES, "207");
}

#[test]
fn a_key_of_another_type_is_refused() {
    let map = |ty: &str, body: &str| format!("let mut v = Map<{ty}, u64>.new(); {body}");
    for body in [
        map("u64", "v.set(\"a\", 1); v.len()"),
        map("u64", "v.get(\"a\")"),
        map("u64", "if v.has(true) { 1 } else { 2 }"),
        map("str", "if v.remove(3) { 1 } else { 2 }"),
        map("str", "v[3]"),
        map("bool", "v[1] = 5; v.len()"),
        map("str", "let t = taint(\"a\"); v.set(t, 1); v.len()"),
        "let mut v = Map.new(); v.set(1.5, 5); v.len()".into(),
        "let mut s = S { m: Map.new() }; s.m.set(\"a\", 1); s.m.len()".into(),
        "let mut b = Box<str> { m: Map<str, u64>.new() }; b.m.get(1)".into(),
    ] {
        let out = engines::refused(&program(&body), "TYPE_MISMATCH");
        assert!(out.contains("Map key type mismatch"), "{body}\n{out}");
    }
}

#[test]
fn every_engine_finds_the_same_keys() {
    for (body, value) in [
        (
            "let mut v = Map<bool, u64>.new(); v.set(true, 7); v.set(false, 9);
             v.get(true) * 100 + v.len() * 10 + v[1 == 2]",
            "729",
        ),
        (
            "let mut v = Map<i64, u64>.new(); v.set(-1, 7); v.set(1, 9);
             let a = if v.has(-2) { 1 } else { 0 }; v.get(-1) * 100 + v.len() * 10 + a",
            "720",
        ),
        (
            "let mut v = Map<str, u64>.new(); v[\"a\"] = 7; v[Str.concat(\"b\", \"c\")] = 9;
             let gone = if v.remove(\"a\") { 1 } else { 0 };
             v.get(\"bc\") * 100 + v.len() * 10 + gone",
            "911",
        ),
        (
            "let mut v = Map.new(); v[3] = 7; v[4] = 9; v.len() * 100 + v[3]",
            "207",
        ),
        (
            "let mut v = StrMap.new(); v.set(\"a\", 7); v.set(\"b\", 9); v.len() * 100 + v[\"a\"]",
            "207",
        ),
        (
            "let mut v = Map<str, u64>.new(); v.set(\"a\", 7);
             let k = taint(\"a\"); if v.has(k) { v.get(k) } else { 1 }",
            "7",
        ),
        (
            "let mut v: Map<u8, u64> = Map.new(); let mut w = Map<i32, u64>.new();
             v.set(200, 7); w.set(-2, 9); if w.has(2) { 1 } else { v.get(200) * 10 + w[-2] }",
            "79",
        ),
        (
            "let mut b = Box<str> { m: Map<str, u64>.new() };
             b.m.set(\"a\", 3); b.m.set(\"b\", 4); b.m.len() * 10 + b.m.get(\"a\")",
            "23",
        ),
    ] {
        runs(body, value);
    }
    for (items, value) in [
        (
            "type Name = str;
             fn main() -> u64 {
               let mut v = Map<Name, u64>.new(); v.set(\"a\", 7); v.set(\"b\", 9); v.len() * 100 + v.get(\"a\")
             }",
            "207",
        ),
        (
            "fn f<T>(a: T, b: T) -> u64 {
               let mut v = Map<T, u64>.new(); v.set(a, 5); v.set(b, 6); v.len() * 10 + v.get(b)
             }
             fn main() -> u64 { f(\"x\", \"y\") * 100 + f(true, false) }",
            "2626",
        ),
    ] {
        engines::runs(&format!("{DECLS}\n{items}"), ENGINES, value);
    }
    engines::runs(
        "module m
         table User { id: Key<User>, n: u64 }
         fn main() -> u64 uses { User } {
           let a = User.insert(5); let b = User.insert(6);
           let mut v = Map<Key<User>, u64>.new(); v.set(a, 3); v.set(b, 4);
           v.len() * 100 + v.get(a) * 10 + v[b]
         }",
        &[&["run"]],
        "234",
    );
}

#[test]
fn an_untyped_vector_holds_the_elements_of_its_place() {
    for (body, value) in [
        (
            "let mut v: Vec<str> = Vec.new(); v.push(\"abc\"); v.push(\"b\"); v.len() * 100 + Str.len(v[0])",
            "203",
        ),
        (
            "let mut v: Vec<f64> = Vec.new(); v.push(1.5); v.push(2.5); if v[0] + v[1] == 4.0 { 1 } else { 0 }",
            "1",
        ),
        (
            "let mut v: Vec<str> = Vec.new(); v.push(\"abc\"); v = Vec.new(); v.push(\"de\"); v.len() * 10 + Str.len(v[0])",
            "12",
        ),
        (
            "let mut v: Vec<K> = Vec.new(); v.push(K { a: 1, b: 2 }); v.push(K { a: 3, b: 4 }); v[1].b * 10 + v[0].a",
            "41",
        ),
    ] {
        runs(body, value);
    }
    engines::runs(
        "module m
         struct N { names: Vec<str> }
         fn mk() -> Vec<str> { Vec.new() }
         fn main() -> u64 {
           let mut v = mk(); v.push(\"abc\");
           let mut n = N { names: Vec.new() }; n.names.push(\"ab\");
           Str.len(v[0]) * 10 + Str.len(n.names.get(0))
         }",
        ENGINES,
        "32",
    );
}

/// `all` puts the order of a map through replacements, removals and growth.
const ORDER: &str = "
/// The keys and the values of `m` are these, in this order.
fn has(m: Map<KEY, u64>, keys: Vec<u64>, values: Vec<u64>) -> bool {
    let k = m.keys();
    let v = m.values();
    if k.len() != keys.len() || v.len() != values.len() { return false; }
    for i in 0..keys.len() { if number(k[i]) != keys[i] || v[i] != values[i] { return false; } }
    true
}
fn replaced() -> bool {
    let mut m = Map<KEY, u64>.new();
    m.set(key(50), 1); m.set(key(3), 2); m.set(key(1000003), 3); m.set(key(17), 4);
    m.set(key(3), 9);
    if !has(m, [50, 3, 1000003, 17], [1, 9, 3, 4]) { return false; }
    let gone = m.remove(key(50));
    m.set(key(50), 5);
    gone && has(m, [3, 1000003, 17, 50], [9, 3, 4, 5])
}
fn grown() -> bool {
    let mut m = Map<KEY, u64>.new();
    let mut keys = Vec.new();
    let mut values = Vec.new();
    for i in 0..1000 {
        let k = i * 7919 % 1009;
        m.set(key(k), i); keys.push(k); values.push(i);
    }
    has(m, keys, values)
}
fn queue() -> bool {
    let mut m = Map<KEY, u64>.new();
    for i in 0..20000 {
        m.set(key(i), i * 2);
        if i >= 10 { let _gone = m.remove(key(i - 10)); }
    }
    let mut keys = Vec.new();
    let mut values = Vec.new();
    for i in 19990..20000 { keys.push(i); values.push(i * 2); }
    has(m, keys, values)
}
fn all() -> u64 {
    if !replaced() { return 1; }
    if !grown() { return 2; }
    if !queue() { return 3; }
    42
}
fn main() -> u64 {
    let outside = all();
    if outside != 42 { return outside; }
    let mut inside = 0;
    arena { inside = all(); }
    if inside != 42 { return 10 + inside; }
    42
}";

#[test]
fn keys_and_values_keep_the_order_of_insertion() {
    for (key, make, number) in [("u64", "n", "k"), ("str", "f\"{n}\"", "Str.to_u64(k)")] {
        let helpers = format!(
            "module order
             fn key(n: u64) -> {key} {{ {make} }}
             fn number(k: {key}) -> u64 {{ {number} }}"
        );
        let source = helpers + &ORDER.replace("KEY", key);
        engines::runs(&source, ALL, "42");
    }
}
