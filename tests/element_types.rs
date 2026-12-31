//! A `Vec` takes only elements of its type. The checker refuses the others. Where it does not know
//! the type of a value, because of a closure or a type parameter, the engines stop with an error.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{refused, runs, ALL, ENGINES};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const TYPES: &str = "module m
struct P { n: u64, m: u64 }
struct H { v: Vec, w: Vec<str> }
enum E { A { s: str }, B }
type Name = str
type Word = u64
type Small = u64 where self < 10;
";

fn main_of(body: &str) -> String {
    format!("{TYPES}fn main() -> u64 uses {{ Task }} {{ {body} }}")
}

fn gives(body: &str, value: &str) {
    runs(&main_of(body), ENGINES, value);
    runs(&main_of(body), &[LLVM], value);
}

/// Every engine stops because the vector `vec` does not hold the value.
fn stops(source: &str, vec: &str) {
    for (args, code) in [(&["run"][..], 1), (&["run", "--jit"], 1), (LLVM, 1)] {
        let (out, err) = cli(source, args, code);
        let out = out + &err;
        assert!(
            out.contains(&format!("a `{vec}` holds ")),
            "{args:?}: {source}\n{out}"
        );
        assert!(out.contains("make a vector for the type"), "{out}");
    }
}

#[test]
fn an_untyped_vector_holds_only_words() {
    for (value, ty) in [
        (r#""abc""#, "str"),
        ("2.5", "f64"),
        (r#"f"{1}""#, "str"),
        ("P { n: 1, m: 2 }", "P"),
        ("E.B", "E"),
        ("[1.5]", "Vec<f64>"),
    ] {
        for new in ["Vec.new()", "Vec<u64>.new()", "Vec.with_capacity(4)"] {
            let source = main_of(&format!("let mut v = {new}; v.push({value}); v.len()"));
            let out = refused(&source, "TYPE_MISMATCH");
            assert!(out.contains("a `Vec` holds u64, found "), "{out}");
            assert!(
                out.contains(&format!("`let mut v = Vec<{ty}>.new();`")),
                "{out}"
            );
        }
    }
    for body in [
        r#"let mut v: Vec = Vec.new(); v.push("abc"); v.len()"#,
        r#"let mut v = Vec.new(); let s: Name = "a"; v.push(s); v.len()"#,
        r#"let mut v = [1, 2]; v.set(0, "a"); v[0]"#,
        r#"let mut v = [1, 2]; v[0] = "a"; v[0]"#,
        r#"let v = [1, 2]; if v.contains("a") { 1 } else { 0 }"#,
        r#"let mut h = H { v: Vec.new(), w: Vec<str>.new() }; h.v.push("a"); h.v.len()"#,
        "let c = Channel.new(); let mut v = Vec.new(); v.push(c); v.len()",
    ] {
        let out = refused(&main_of(body), "TYPE_MISMATCH");
        assert!(out.contains("a `Vec` holds u64, found "), "{out}");
    }
}

#[test]
fn an_element_equals_a_value_of_its_type() {
    for body in [
        "let c = Color.Red; if [Color.Red].get(0) == c { 1 } else { 0 }",
        "let v = [Color.Red, Color.Green]; let c = Color.Red; if v[1] != c { 1 } else { 0 }",
    ] {
        let source = format!("enum Color {{ Red, Green }}\nfn main() -> u64 {{ {body} }}");
        runs(&source, ALL, "1");
    }
    // So far only the interpreter runs a vector of `bool`.
    for body in [
        "let v = flags(); if v[0] == true && v[1] != true { 1 } else { 0 }",
        "let v: Vec<bool> = [true, false]; if v[0] && !v[1] && v.get(0) { 1 } else { 0 }",
        "let v: Vec<bool> = [false, true, false]; let mut n = 0; for x in v { if x { n += 1; } } n",
    ] {
        let source = format!(
            "fn flags() -> Vec<bool> {{
    let mut v = Vec<bool>.new(); v.push(true); v.push(false); v
}}
fn main() -> u64 {{ {body} }}"
        );
        runs(&source, &ALL[..1], "1");
    }
}

#[test]
fn a_typed_vector_holds_only_its_type() {
    for (vec, body) in [
        ("Vec<str>", "let mut v = Vec<str>.new(); v.push(5); v.len()"),
        ("Vec<str>", r#"let mut v = ["a"]; v.set(0, 2.5); v.len()"#),
        ("Vec<str>", r#"let mut v = ["a"]; v[0] = 5; v.len()"#),
        (
            "Vec<str>",
            r#"let v = ["a"]; if v.contains(5) { 1 } else { 0 }"#,
        ),
        (
            "Vec<str>",
            "let mut h = H { v: Vec.new(), w: Vec<str>.new() }; h.w.push(5); 1",
        ),
        (
            "Vec<f64>",
            r#"let mut v = Vec<f64>.new(); v.push("a"); v.len()"#,
        ),
        (
            "Vec<u8>",
            r#"let mut v = Vec<u8>.new(); v.push("a"); v.len()"#,
        ),
        ("Vec<u8>", "let mut v = Vec<u8>.new(); v.push(2.5); v.len()"),
        (
            "Vec<f32>",
            r#"let mut v = Vec<f32>.new(); v.push("a"); v.len()"#,
        ),
        ("Vec<P>", "let mut v = Vec<P>.new(); v.push(5); v.len()"),
    ] {
        let out = refused(&main_of(body), "TYPE_MISMATCH");
        assert!(out.contains(&format!("a `{vec}` holds ")), "{out}");
    }
}

#[test]
fn a_label_does_not_get_lost_in_a_vector() {
    for ty in ["Tainted<u64>", "Secret<alice, u64>"] {
        let source = format!(
            "module m
             fn f(x: {ty}) -> u64 {{ let mut v = Vec.new(); v.push(x); v[0] }}
             fn main() -> u64 {{ 3 }}"
        );
        refused(&source, "TYPE_MISMATCH");
    }
}

#[test]
fn a_vector_converts_numbers() {
    gives("let mut v = Vec.new(); v.push(true); v[0]", "1");
    gives("let mut v = [5]; v.set(0, true); v[0]", "1");
    gives("let v = [1]; if v.contains(true) { 7 } else { 8 }", "7");
    let negative = "let x: i64 = -3; let mut v = Vec.new(); v.push(x); let r: i64 = v[0];
                    if r == -3 { 7 } else { 8 }";
    gives(negative, "7");
    gives(
        "let x: Small = 3; let mut v = Vec<Small>.new(); v.push(4); v.push(x); v[1]",
        "3",
    );
    let floats = |ty: &str| {
        format!(
            "let i: i64 = -3; let n = 2; let mut v = Vec<{ty}>.new();
             v.push(i); v.push(n); v.push(1.5); v.set(1, 4);
             if v[0] == -3.0 && v[1] == 4.0 && v[2] == 1.5 {{ 7 }} else {{ 8 }}"
        )
    };
    gives(&floats("f64"), "7");
    gives(&floats("f32"), "7");
}

/// 300 is 44 as a `u8`, and 4 - 5 is below zero only as an `i64`.
#[test]
fn an_element_has_the_type_that_the_program_declares() {
    let below = |x: &str| format!("if {x} < 0 {{ 1 }} else {{ 0 }}");
    let bytes = "let mut v = Vec<Vec<u8>>.new(); v.push([300]);";
    let signed = "let mut v = Vec<Vec<i64>>.new(); v.push([4]);";
    let maps = "let mut v = Vec<Map<u64, i64>>.new(); v.push(Map.new()); let mut w = v[0];";
    let byte_map = "let mut m = Map<u64, Vec<u8>>.new(); m[1] = [300];";
    let signed_map = "let mut m = Map<u64, Vec<i64>>.new(); m[1] = [4];";
    for (body, value) in [
        (format!("{bytes} let w = v[0]; w[0]"), "44"),
        (format!("{bytes} let w = v.get(0); w[0]"), "44"),
        (
            format!("{bytes} let mut n = 0; for w in v {{ n += w[0]; }} n"),
            "44",
        ),
        (
            format!("{bytes} v.set(0, [299]); let mut w = v[0]; w[0] += 2; w[0]"),
            "45",
        ),
        (
            "let v: Vec<Vec<u8>> = [[300]]; let w = v[0]; w[0]".to_string(),
            "44",
        ),
        (
            "let v: Vec<Vec<Vec<u8>>> = [[[300]]]; let w = v[0]; let x = w[0]; x[0]".to_string(),
            "44",
        ),
        (format!("{signed} let w = v[0]; {}", below("w[0] - 5")), "1"),
        (
            format!("{signed} let mut w = v[0]; w[0] -= 5; {}", below("w[0]")),
            "1",
        ),
        (format!("{maps} w[1] = 4; {}", below("w[1] - 5")), "1"),
        (format!("{maps} w[1] -= 5; {}", below("w[1]")), "1"),
        (format!("{byte_map} let w = m[1]; w[0]"), "44"),
        (format!("{byte_map} let w = m.get(1); w[0]"), "44"),
        (format!("{byte_map} let w = m.get_or(1, [7]); w[0]"), "44"),
        (format!("{byte_map} let w = m.get_or(2, [299]); w[0]"), "43"),
        (
            format!("{signed_map} let w = m[1]; {}", below("w[0] - 5")),
            "1",
        ),
        (
            "let c = Channel<Vec<Vec<u8>>>.new(); c.send([[300]]);
             let v = c.recv(); let w = v[0]; w[0]"
                .to_string(),
            "44",
        ),
    ] {
        // The native engines do not support these containers, or lose their elements.
        runs(&main_of(&body), &[ENGINES[0]], value);
    }
    for (body, value) in [
        (
            "let mut m = Map<u64, Vec<u8>>.new(); m.set(1, [300]); let w = m.get(1); w[0]"
                .to_string(),
            "44",
        ),
        (
            format!(
                "let mut m = Map<u64, Vec<i64>>.new(); m.set(1, [-4]); let w = m.get(1); {}",
                below("w[0]")
            ),
            "1",
        ),
        (
            format!(
                "let c = Channel<Map<u64, i64>>.new(); c.send(Map.new());
                 let mut w = c.recv(); w[1] = 4; {}",
                below("w[1] - 5")
            ),
            "1",
        ),
        (
            "let mut v = Vec<P>.new(); v.push(P { n: 10, m: 2 });
             let mut p = v[0]; p.n += 5; v.set(0, p); v[0].n"
                .to_string(),
            "15",
        ),
        (
            "let c = Channel<Vec<u8>>.new(); c.send([300]); let w = c.recv(); w[0]".to_string(),
            "44",
        ),
        (
            format!(
                "let mut m = Map<u64, i64>.new(); m[1] = 4; let x = m[1]; {}",
                below("x - 5")
            ),
            "1",
        ),
        (format!("let v: Vec<i64> = [-1]; {}", below("v[0]")), "1"),
        (
            "let mut v = Vec<Word>.new(); v.push(3); v[0] += 5; v[0]".to_string(),
            "8",
        ),
        (
            "let mut v = Vec<Small>.new(); v.push(3); v[0] += 5; v[0]".to_string(),
            "8",
        ),
        (
            "let mut v = Vec<Small>.new(); v.push(3); v[0] = 8; v[0]".to_string(),
            "8",
        ),
    ] {
        gives(&body, value);
    }
}

#[test]
fn every_vector_checks_its_index() {
    for (ty, value, vec) in [
        ("u64", "1", "Vec"),
        ("i64", "-1", "Vec"),
        ("f64", "1.5", "Vec"),
        ("str", r#""a""#, "Vec"),
        ("P", "P { n: 1, m: 2 }", "Vec"),
        ("u8", "1", "Vec<u8>"),
        ("f32", "1.5", "Vec<f32>"),
    ] {
        let field = if ty == "P" { ".n" } else { "" };
        for (access, op) in [
            (format!("let x = v.get(1){field};"), "index"),
            (format!("let x = v[1]{field};"), "index"),
            (format!("v.set(1, {value});"), "set index"),
            (format!("v[1] = {value};"), "set index"),
        ] {
            let source = main_of(&format!(
                "let mut v = Vec<{ty}>.new(); v.push({value}); {access} v.len()"
            ));
            for args in ENGINES {
                let (out, err) = cli(&source, args, 1);
                assert!(
                    format!("{out}{err}").contains(&format!("{vec} {op} 1 out of bounds (len=1)")),
                    "{args:?}: {source}\n{out}{err}"
                );
            }
        }
    }
}

#[test]
fn a_generic_function_can_fill_a_vector() {
    let source = r#"module m
        fn all<T>(x: T) -> Vec<T> { let mut v = Vec<T>.new(); v.push(x); v.push(x); v }
        fn word<T>(x: T) -> u64 { let mut v = Vec.new(); v.push(x); v[0] }
        fn main() -> u64 {
            let s = all("abc"); let f = all(2.5);
            if f[1] == 2.5 { Str.len(s[1]) * 10 + word(6) } else { 0 }
        }"#;
    runs(source, ENGINES, "36");
    runs(source, &[LLVM], "36");
    let source = r#"module m
        fn word<T>(x: T) -> u64 { let mut v = Vec.new(); v.push(x); v[0] }
        fn main() -> u64 { word("abc") }"#;
    stops(source, "Vec");
}

#[test]
fn a_closure_can_fill_a_vector_of_its_type() {
    for (body, value) in [
        (
            r#"let mut v = Vec<str>.new(); let g = |x| v.push(x); g("abc"); Str.len(v[0])"#,
            "3",
        ),
        (
            "let mut v = Vec<f64>.new(); let g = |x| v.push(x); g(2.5); g(2);
             if v[0] == 2.5 && v[1] == 2.0 { 7 } else { 8 }",
            "7",
        ),
        (
            "let mut v = Vec.new(); let g = |x| v.push(x); g(6); g(true); v[0] * 10 + v[1]",
            "61",
        ),
        (
            r#"let mut v = Vec<str>.new();
               let g = |x| if 1 == 1 { let y = x; v.push(y); 1 } else { 0 };
               g("abc"); Str.len(v[0])"#,
            "3",
        ),
        (
            r#"let g = |x| x; let r = g("abc"); let mut v = Vec<str>.new(); v.push(r); v.push(g("de"));
               Str.len(v[0]) * 10 + Str.len(v[1])"#,
            "32",
        ),
        (
            r#"let g = |x| if 1 == 1 { let mut v = [x]; v.push("de"); Str.len(v[0]) * 10 + Str.len(v[1]) }
                           else { 0 };
               g("abc")"#,
            "32",
        ),
        (
            r#"let mut v = Vec<str>.new(); let g = |x| match x { n => v.push(n) }; g("abc"); Str.len(v[0])"#,
            "3",
        ),
        (
            r#"let g = |x| x; let mut v = Vec<str>.new(); for y in [g("abc")] { v.push(y); } Str.len(v[0])"#,
            "3",
        ),
        (
            r#"let g = |x| x; let w = [g("abc"), g("de")]; let mut v = Vec<str>.new();
               for y in w { let z = y; v.push(z); } Str.len(v[0]) * 10 + Str.len(v[1])"#,
            "32",
        ),
        (
            r#"let mut v = Vec<str>.new();
               let g = |x| if 1 == 1 { let w = [x]; for y in w { v.push(y); } v.len() } else { 0 };
               g("abc") * 10 + Str.len(v[0])"#,
            "13",
        ),
    ] {
        gives(body, value);
    }
}

#[test]
fn a_closure_cannot_put_a_wrong_value_into_a_vector() {
    for (vec, body) in [
        (
            "Vec",
            r#"let g = |x| if 1 == 1 { let mut v = Vec.new(); v.push(x); v[0] } else { 0 }; g("abc")"#,
        ),
        (
            "Vec",
            "let g = |x| if 1 == 1 { let mut v = Vec.new(); v.push(x); v[0] } else { 0 }; g(2.5)",
        ),
        (
            "Vec",
            r#"let mut v = Vec.new(); let g = |x| v.push(x); g("abc"); v[0]"#,
        ),
        (
            "Vec",
            "let mut v = Vec.new(); let g = |x| v.push(x); g(P { n: 1, m: 2 }); v.len()",
        ),
        (
            "Vec",
            r#"let mut v = [4]; let g = |x| if 1 == 1 { v[0] = x; 1 } else { 0 }; g("abc"); v[0]"#,
        ),
        (
            "Vec",
            r#"let mut v = [4]; let g = |x| v.set(0, x); g("abc"); v[0]"#,
        ),
        (
            "Vec",
            r#"let v = [0]; let g = |x| v.contains(x); if g("abc") { 1 } else { 0 }"#,
        ),
        (
            "Vec",
            r#"let g = |x| x; let r = g("abc"); let mut v = Vec.new(); v.push(r); v[0]"#,
        ),
        (
            "Vec<str>",
            "let mut v = Vec<str>.new(); let g = |x| v.push(x); g(5); v.len()",
        ),
        (
            "Vec<f64>",
            r#"let mut v = Vec<f64>.new(); let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
        (
            "Vec<u8>",
            r#"let mut v = Vec<u8>.new(); let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
        (
            "Vec<f32>",
            r#"let mut v = Vec<f32>.new(); let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
    ] {
        // The checker knows what the closure gets at each call.
        let report = refused(&main_of(body), "TYPE_MISMATCH");
        assert!(report.contains(&format!("a `{vec}` holds ")), "{report}");
    }
    // The checker does not look at the elements of a vector literal.
    for (vec, body) in [
        (
            "Vec",
            r#"let g = |x| if 1 == 1 { let v = [5, x]; v[1] } else { 0 }; g("abc")"#,
        ),
        (
            "Vec<str>",
            r#"let g = |x| if 1 == 1 { let v = [x, 5]; v.len() } else { 0 }; g("abc")"#,
        ),
    ] {
        stops(&main_of(body), vec);
    }
}
