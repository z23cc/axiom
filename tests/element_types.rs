//! A `Vec` takes only elements of its type. The checker refuses the others. Where it does not know
//! the type of a value, because of a closure or a type parameter, the engines stop with an error.
use crate::engines;
use crate::support;
use engines::{ALL, ENGINES, agree_all, agree_in, no_check, refused, runs};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const TYPES: &str = "module m
struct P { n: u64, m: u64 }
struct H { v: Vec<u64>, w: Vec<str> }
enum E { A { s: str }, B }
type Name = str;
type Word = u64;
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
        ("new P { n: 1, m: 2 }", "P"),
        ("E.B", "E"),
        ("[1.5]", "Vec<f64>"),
    ] {
        for new in [": Vec<u64> = []", " = Vec.with_capacity(4)"] {
            let source = main_of(&format!("let mut v{new}; v.push({value}); v.len()"));
            let out = refused(&source, "TYPE_MISMATCH");
            assert!(out.contains("a `Vec` holds u64, found "), "{out}");
            assert!(
                out.contains(&format!("`let mut v: Vec<{ty}> = [];`")),
                "{out}"
            );
        }
    }
    for body in [
        r#"let mut v: Vec<u64> = []; v.push("abc"); v.len()"#,
        r#"let mut v: Vec<u64> = []; let s: Name = "a"; v.push(s); v.len()"#,
        r#"let mut v = [1, 2]; v[0] = "a"; v[0]"#,
        r#"let mut v = [1, 2]; v[0] = "a"; v[0]"#,
        r#"let v = [1, 2]; if v.contains("a") { 1 } else { 0 }"#,
        r#"let mut h = new H { v: [], w: [] }; h.v.push("a"); h.v.len()"#,
        "let c = Channel.new(); let mut v: Vec<u64> = []; v.push(c); v.len()",
    ] {
        let out = refused(&main_of(body), "TYPE_MISMATCH");
        assert!(out.contains("a `Vec` holds u64, found "), "{out}");
    }
}

#[test]
fn an_element_equals_a_value_of_its_type() {
    for body in [
        "let c = Color.Red; if [Color.Red][0] == c { 1 } else { 0 }",
        "let v = [Color.Red, Color.Green]; let c = Color.Red; if v[1] != c { 1 } else { 0 }",
    ] {
        let source = format!("enum Color {{ Red, Green }}\nfn main() -> u64 {{ {body} }}");
        runs(&source, ALL, "1");
    }
    // So far only the interpreter runs a vector of `bool`.
    for body in [
        "let v = flags(); if v[0] && !v[1] { 1 } else { 0 }",
        "let v: Vec<bool> = [true, false]; if v[0] && !v[1] && v[0] { 1 } else { 0 }",
        "let v: Vec<bool> = [false, true, false]; let mut n = 0; for x in v { if x { n += 1; } } n",
    ] {
        let source = format!(
            "fn flags() -> Vec<bool> {{
    let mut v: Vec<bool> = []; v.push(true); v.push(false); v
}}
fn main() -> u64 {{ {body} }}"
        );
        runs(&source, &ALL[..1], "1");
    }
}

const PLACES: &str = "struct P { x: u64 }
struct Q { y: str }
struct H { w: Vec<str>, f: Vec<f64> }
enum E { A { w: Vec<str> }, B }
impl P { fn first(self, v: Vec<str>) -> u64 { v[0].len() } }
type Name = str;
fn texts(v: Vec<str>) -> u64 { v[0].len() }
fn points(v: Vec<P>) -> u64 { v[0].x }
fn total(v: Vec<f64>) -> u64 { if v[0] + v[1] == 3.0 { 1 } else { 0 } }
fn signed(v: Vec<i64>) -> i64 { v[0] + v[1] }
fn halves() -> Vec<f64> { [1, 2] }
fn names() -> Vec<str> { [\"ab\", \"cde\"] }";

#[test]
fn each_element_of_a_literal_fits_into_the_vector_of_its_place() {
    for (vec, body) in [
        ("Vec<str>", "texts([5, 6])"),
        (
            "Vec<str>",
            "let n = 2; texts(if n > 1 { [5] } else { [\"a\"] })",
        ),
        (
            "Vec<str>",
            "let n = 2; texts(match n { 2 => [5], _ => [\"a\"] })",
        ),
        ("Vec<str>", "let p = new P { x: 1 }; p.first([5])"),
        ("Vec<str>", "let mut v = [\"a\"]; v = [5]; v[0].len()"),
        ("Vec<str>", "let v: Vec<str> = [5, 6]; v[1].len()"),
        ("Vec<str>", "let v = [\"abc\", 5]; v[1].len()"),
        (
            "Vec<str>",
            "let h = new H { w: [5], f: [1.5] }; h.w[0].len()",
        ),
        (
            "Vec<str>",
            "match new E.A { w: [5] } { E.A as a => a.w[0].len(), _ => 0 }",
        ),
        (
            "Vec<str>",
            "let mut v: Vec<Vec<str>> = []; v.push([5]); v.len()",
        ),
        (
            "Vec<str>",
            "let mut m = Map<u64, Vec<str>>.new(); m[1] = [5]; m.len()",
        ),
        (
            "Vec<str>",
            "let c = Channel<Vec<str>>.new(); c.send([5]); c.len()",
        ),
        ("Vec", "let v = [5, \"abc\"]; v[0]"),
        ("Vec", "let v = [2, 1.5]; v.len()"),
        (
            "Vec",
            "let s: Secret<owner, u64> = secret(5); let v = [1, s]; v.len()",
        ),
        ("Vec<P>", "points([5])"),
        (
            "Vec<P>",
            "let v = [new P { x: 1 }, new Q { y: \"a\" }]; v[1].x",
        ),
        (
            "Vec<Q>",
            "let v = [new Q { y: \"a\" }, new P { x: 1 }]; v[1].y.len()",
        ),
        ("Vec<bool>", "let v = [true, 5]; v.len()"),
        ("Vec<bool>", "let v = [true, \"a\"]; v.len()"),
    ] {
        let source = format!("module m\n{PLACES}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        no_check(&source, "TYPE_MISMATCH", &format!("a `{vec}` holds "));
    }
    for item in [
        "fn f() -> Vec<str> { [5, 6] }",
        "fn f(n: u64) -> Vec<str> { if n > 1 { return [5, 6]; } [\"a\"] }",
        "fn f(v: Vec<Vec<str>>) -> u64 { v.len() } fn g() -> u64 { f([[5]]) }",
    ] {
        let source = format!("module m\n{item}\nfn main() -> u64 {{ 1 }}");
        no_check(
            &source,
            "TYPE_MISMATCH",
            "a `Vec<str>` holds str, found u64",
        );
    }
}

#[test]
fn a_literal_has_the_type_of_its_place_on_every_engine() {
    agree_all(
        PLACES,
        "",
        &[
            ("total([1, 2]) * 10 + total([0.5, 2.5])", 11),
            (
                "let v = halves(); let mut w = [0.5]; w = [3]; if v[1] + w[0] == 5.0 { 1 } else { 0 }",
                1,
            ),
            (
                "let v = [1.5, 2]; if v[0] + v[1] == 3.5 { 1 } else { 0 }",
                1,
            ),
            ("let v = names(); v[1].len()", 3),
            (
                "let mut v = [\"a\"]; v = [\"bcd\", \"e\"]; v[0].len() * 10 + v.len()",
                32,
            ),
            (
                "let n: Name = \"ab\"; let v = [n, \"c\"]; v[0].len() * 10 + v[1].len()",
                21,
            ),
            (
                "let n: u64 = 7; if signed([I64.from_bits(n), -2]) == 5 { 1 } else { 0 }",
                1,
            ),
            (
                "let n: u64 = 7; let v: Vec<i64> = [I64.from_bits(n), -2]; if v[0] + v[1] == 5 { 1 } else { 0 }",
                1,
            ),
            ("let v = [new P { x: 1 }, new P { x: 7 }]; v[1].x", 7),
            (
                "let h = new H { w: [\"ab\"], f: [1, 2] }; if h.f[1] == 2.0 { h.w[0].len() } else { 0 }",
                2,
            ),
        ],
    );
    // Only the interpreter runs a vector of vectors.
    let nested = "module m
         fn f(v: Vec<Vec<str>>) -> u64 { v[1][0].len() }
         fn g(v: Vec<Vec<f64>>) -> u64 { if v[1][0] == 2.0 { 1 } else { 0 } }
         fn main() -> u64 { f([[\"a\"], [\"bcd\"]]) * 10 + g([[1], [2, 3]]) }";
    runs(nested, &[&["run"]], "31");
}

#[test]
fn a_literal_that_a_closure_returns_has_the_type_of_its_result() {
    let items = "effect E { fn get(x: u64) -> Vec<f64>; }
         fn texts(g: fn(u64) -> Vec<str>) -> u64 { g(0).len() * 10 + g(1).len() }
         fn floats(g: fn(u64) -> Vec<f64>) -> u64 { let v = g(0); if v[1] == 6.0 { v.len() } else { 9 } }";
    agree_all(
        items,
        "",
        &[
            (
                "texts(|x| if x == 0 { return []; [\"b\"] } else { [\"a\"] })",
                1,
            ),
            (
                "floats(|x| if x == 0 { return [5, 6]; [1.5] } else { [2.5] })",
                2,
            ),
            (
                "let v = handle E.get(0) with E { get(x) => if x == 0 { return [5, 6]; [1.5] } else { [2.5] } }; if v[1] == 6.0 { v.len() } else { 9 }",
                2,
            ),
        ],
    );
    let source = format!(
        "module m\n{items}\nfn main() -> u64 {{ texts(|x| if x == 0 {{ return [5]; [\"b\"] }} else {{ [\"a\"] }}) }}"
    );
    no_check(&source, "TYPE_MISMATCH", "a `Vec<str>` holds str");
}

#[test]
fn a_vector_of_bools_holds_bools_on_every_engine() {
    agree_all(
        "enum E { F { f: Vec<bool> }, B }
         fn second(v: Vec<bool>) -> bool { v[1] }",
        "",
        &[
            (
                "let v = [true, false]; if v[0] && !v[1] { 1 } else { 0 }",
                1,
            ),
            (
                "let mut v: Vec<bool> = []; v.push(true); if v[0] { 1 } else { 0 }",
                1,
            ),
            (
                "let mut v: Vec<bool> = []; v.push(true); let x: bool = v[0]; if x { 1 } else { 0 }",
                1,
            ),
            ("if second([false, true]) { 1 } else { 0 }", 1),
            (
                "let mut v = [true, false]; v[1] = v[0]; v[0] = 1 > 2; if v[1] && !v[0] { v.len() } else { 0 }",
                2,
            ),
            (
                "let mut n = 0; for b in [true, false, true] { if b { n += 1; } } n",
                2,
            ),
            (
                "let e = new E.F { f: [true] }; match e { E.F as a => if a.f[0] { 5 } else { 6 }, _ => 0 }",
                5,
            ),
        ],
    );
}

#[test]
fn a_typed_vector_holds_only_its_type() {
    for (vec, body) in [
        ("Vec<str>", "let mut v: Vec<str> = []; v.push(5); v.len()"),
        ("Vec<str>", r#"let mut v = ["a"]; v[0] = 2.5; v.len()"#),
        ("Vec<str>", r#"let mut v = ["a"]; v[0] = 5; v.len()"#),
        (
            "Vec<str>",
            r#"let v = ["a"]; if v.contains(5) { 1 } else { 0 }"#,
        ),
        (
            "Vec<str>",
            "let mut h = new H { v: [], w: [] }; h.w.push(5); 1",
        ),
        (
            "Vec<f64>",
            r#"let mut v: Vec<f64> = []; v.push("a"); v.len()"#,
        ),
        (
            "Vec<u8>",
            r#"let mut v: Vec<u8> = []; v.push("a"); v.len()"#,
        ),
        ("Vec<u8>", "let mut v: Vec<u8> = []; v.push(2.5); v.len()"),
        (
            "Vec<f32>",
            r#"let mut v: Vec<f32> = []; v.push("a"); v.len()"#,
        ),
        ("Vec<P>", "let mut v: Vec<P> = []; v.push(5); v.len()"),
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
             fn f(x: {ty}) -> u64 {{ let mut v: Vec<u64> = []; v.push(x); v[0] }}
             fn main() -> u64 {{ 3 }}"
        );
        refused(&source, "TYPE_MISMATCH");
    }
}

#[test]
fn a_vector_converts_numbers() {
    gives("let mut v: Vec<u64> = []; v.push(true); v[0]", "1");
    gives("let mut v = [5]; v.set(0, true); v[0]", "1");
    gives("let v = [1]; if v.contains(true) { 7 } else { 8 }", "7");
    let negative = "let x: i64 = -3; let mut v = []; v.push(x); let r: i64 = v[0];
                    if r == -3 { 7 } else { 8 }";
    gives(negative, "7");
    gives(
        "let x: Small = 3; let mut v: Vec<Small> = []; v.push(4); v.push(x); v[1]",
        "3",
    );
    let floats = |ty: &str| {
        format!(
            "let i: i64 = -3; let n = 2; let mut v: Vec<{ty}> = [];
             v.push(i); v.push(n); v.push(1.5); v.set(1, 4);
             if v[0] == -3.0 && v[1] == 4.0 && v[2] == 1.5 {{ 7 }} else {{ 8 }}"
        )
    };
    gives(&floats("f64"), "7");
    gives(&floats("f32"), "7");
}

/// A value has 64 bits, so only an element and a value of C can be an `f32`.
#[test]
fn an_f32_is_an_element_or_a_value_of_c() {
    for (source, what) in [
        ("fn f() -> u64 { let x: f32 = 1.5; 1 }", "the variable `x`"),
        (
            "fn f(b: bool) -> u64 { if b { let x: Half = 1.5; } 1 }",
            "the variable `x`",
        ),
        ("fn f(x: f32) -> u64 { 1 }", "the parameter `x`"),
        ("fn f(x: fn(f32) -> u64) -> u64 { 1 }", "the parameter `x`"),
        (
            "fn f() -> u64 { let x: (f32, u64) = (1.5, 2); 1 }",
            "the variable `x`",
        ),
        ("fn f() -> f32 { 1.5 }", "the result of `f`"),
        ("fn f() -> Option<Half> { None }", "the result of `f`"),
        ("struct P { x: f32 }", "the field `x`"),
        ("#[repr(C)]\nstruct P { x: f32 }", "the field `x`"),
        ("enum E { A { x: f32 }, B }", "the field `x`"),
        ("table T { x: f32 }", "the field `x`"),
        ("trait R { fn g(self) -> f32; }", "the result of `g`"),
        ("extern fn q(x: Option<f32>);", "the parameter `x`"),
        ("extern fn q() -> (f32, u64);", "the result of `q`"),
        // Each of these had an `f64` in the place of the `f32`.
        (
            "fn f() -> f64 { let b = new Bx<f32> { x: 0.1 }; b.x }",
            "the type `Bx<f32>`",
        ),
        (
            "fn f() -> f64 { let b = new Bx<Half> { x: 0.1 }; b.x }",
            "the type `Bx<Half>`",
        ),
        (
            "fn f() -> f64 { let b = new In<f32> { b: new Bx<f64> { x: 0.1 } }; b.b.x }",
            "the type `In<f32>`",
        ),
        (
            "fn f() -> f64 { let b = new Ho<f32> { v: [0.1] }; b.v[0] }",
            "the type `Ho<f32>`",
        ),
        (
            "fn f() -> u64 { let b = new En<f32>.A { x: 0.1 }; 1 }",
            "the type `En<f32>`",
        ),
        (
            "fn f() -> u64 { let m = Map<u64, f32>.new(); 1 }",
            "the type `Map<u64,f32>`",
        ),
        ("struct P { b: Bx<Bx<f32>> }", "the field `b`"),
        ("struct P { b: Vec<Bx<Half>> }", "the field `b`"),
        ("struct P { b: Vec<(f32, u64)> }", "the field `b`"),
        ("struct P { b: Vec<Option<f32>> }", "the field `b`"),
        ("struct P { b: [f32; 4] }", "the field `b`"),
        ("struct P { b: Vec<Above> }", "the field `b`"),
    ] {
        let source = format!(
            "module m type Half = f32; type Above = f32 where self > 0.0;
             struct Bx<T> {{ x: T }} struct In<T> {{ b: Bx<T> }} struct Ho<T> {{ v: Vec<T> }}
             enum En<T> {{ A {{ x: T }}, B }}\n{source}"
        );
        engines::no_check(&source, "F32_VALUE", what);
    }
    let allowed = "module m
        type Half = f32;
        struct Cloud { weights: Vec<f32> }
        extern fn fabsf(x: f32) -> Half;
        fn first(v: Vec<f32>) -> f64 { let x = v[0]; x }
        fn same<T>(x: T) -> T { x }
        @gpu fn twice(x: f32) -> f32 { x * 2.0 }
        struct Bx<Half> { x: Half }
        fn boxed<Half>(x: Half) -> Bx<Half> { let y: Half = x; new Bx<Half> { x: y } }
        fn main() -> u64 {
            let rows: Vec<Vec<Half>> = [[0.5]];
            let cloud = new Cloud { weights: [0.1, 1.5] };
            let found: Option<f64> = cloud.weights.find(|x| x > 1.0);
            if same(first(cloud.weights)) == 0.1 { 1 } else { boxed(cloud.weights.len()).x * rows.len() + found.map(|x| 1).unwrap_or(0) }
        }";
    runs(allowed, ALL, "3");
    // The program can use the name for a type of its own.
    engines::agree(
        "module m type f32 = u64; fn f(x: f32) -> u64 { x } fn main() -> u64 { f(3) }",
        3,
    );
}

/// A vector in another one keeps its own element type. 4 - 5 is below zero only as an `i64`.
#[test]
fn an_element_has_the_type_that_the_program_declares() {
    let below = |x: &str| format!("if {x} < 0 {{ 1 }} else {{ 0 }}");
    let bytes = "let mut v: Vec<Vec<u8>> = []; v.push([43 + 1]);";
    let signed = "let mut v: Vec<Vec<i64>> = []; v.push([4]);";
    let maps = "let mut v: Vec<Map<u64, i64>> = []; v.push(Map<u64, i64>.new()); let mut w = v[0].clone();";
    let byte_map = "let mut m = Map<u64, Vec<u8>>.new(); m[1] = [43 + 1];";
    let signed_map = "let mut m = Map<u64, Vec<i64>>.new(); m[1] = [4];";
    for (body, value) in [
        (format!("{bytes} let w = v[0]; w[0]"), "44"),
        (format!("{bytes} let w = v[0]; w[0]"), "44"),
        (
            format!("{bytes} let mut n = 0; for w in v {{ n += w[0]; }} n"),
            "44",
        ),
        (
            format!("{bytes} v[0] = [42 + 1]; let mut w = v[0].clone(); w[0] += 2; w[0]"),
            "45",
        ),
        (
            "let v: Vec<Vec<u8>> = [[43 + 1]]; let w = v[0]; w[0]".to_string(),
            "44",
        ),
        (
            "let v: Vec<Vec<Vec<u8>>> = [[[43 + 1]]]; let w = v[0]; let x = w[0]; x[0]".to_string(),
            "44",
        ),
        (format!("{signed} let w = v[0]; {}", below("w[0] - 5")), "1"),
        (
            format!(
                "{signed} let mut w = v[0].clone(); w[0] -= 5; {}",
                below("w[0]")
            ),
            "1",
        ),
        (
            format!("{maps} w[1] = 4; {}", below("w.get_or(1, 0) - 5")),
            "1",
        ),
        (
            format!(
                "{maps} w[1] = w.get_or(1, 0) - 5; {}",
                below("w.get_or(1, 0)")
            ),
            "1",
        ),
        (format!("{byte_map} let w = m[1]; w[0]"), "44"),
        (format!("{byte_map} let w = m[1]; w[0]"), "44"),
        (format!("{byte_map} let w = m.get_or(1, [7]); w[0]"), "44"),
        (
            format!("{byte_map} let w = m.get_or(2, [42 + 1]); w[0]"),
            "43",
        ),
        (
            format!("{signed_map} let w = m[1]; {}", below("w[0] - 5")),
            "1",
        ),
        (
            "let c = Channel<Vec<Vec<u8>>>.new(); c.send([[43 + 1]]);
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
            "let mut m = Map<u64, Vec<u8>>.new(); m[1] = [43 + 1]; let w = m[1]; w[0]".to_string(),
            "44",
        ),
        (
            format!(
                "let mut m = Map<u64, Vec<i64>>.new(); m[1] = [-4]; let w = m[1]; {}",
                below("w[0]")
            ),
            "1",
        ),
        (
            format!(
                "let c = Channel<Map<u64, i64>>.new(); c.send(Map<u64, i64>.new());
                 let mut w = c.recv(); w[1] = 4; {}",
                below("w.get_or(1, 0) - 5")
            ),
            "1",
        ),
        (
            "let mut v: Vec<P> = []; v.push(new P { n: 10, m: 2 });
             let mut p = v[0]; p.n += 5; v[0] = p; v[0].n"
                .to_string(),
            "15",
        ),
        (
            "let c = Channel<Vec<u8>>.new(); c.send([43 + 1]); let w = c.recv(); w[0]".to_string(),
            "44",
        ),
        (
            format!(
                "let mut m = Map<u64, i64>.new(); m[1] = 4; let x = m.get_or(1, 0); {}",
                below("x - 5")
            ),
            "1",
        ),
        (format!("let v: Vec<i64> = [-1]; {}", below("v[0]")), "1"),
        (
            "let mut v: Vec<Word> = []; v.push(3); v[0] += 5; v[0]".to_string(),
            "8",
        ),
        (
            "let mut v: Vec<Small> = []; v.push(3); v[0] += 5; v[0]".to_string(),
            "8",
        ),
        (
            "let mut v: Vec<Small> = []; v.push(3); v[0] = 8; v[0]".to_string(),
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
        ("P", "new P { n: 1, m: 2 }", "Vec"),
        ("u8", "1", "Vec<u8>"),
        ("f32", "1.5", "Vec<f32>"),
    ] {
        let field = if ty == "P" { ".n" } else { "" };
        for (access, op) in [
            (format!("let x = v[1]{field};"), "index"),
            (format!("let x = v[1]{field};"), "index"),
            (format!("v[1] = {value};"), "set index"),
            (format!("v[1] = {value};"), "set index"),
        ] {
            let source = main_of(&format!(
                "let mut v: Vec<{ty}> = []; v.push({value}); {access} v.len()"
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
        fn all<T>(x: T) -> Vec<T> { let mut v: Vec<T> = []; v.push(x); v.push(x); v }
        fn word<T>(x: T) -> u64 { let mut v: Vec<u64> = []; v.push(x); v[0] }
        fn main() -> u64 {
            let s = all("abc"); let f = all(2.5);
            if f[1] == 2.5 { s[1].len() * 10 + word(6) } else { 0 }
        }"#;
    runs(source, ENGINES, "36");
    runs(source, &[LLVM], "36");
    let source = r#"module m
        fn word<T>(x: T) -> u64 { let mut v: Vec<u64> = []; v.push(x); v[0] }
        fn main() -> u64 { word("abc") }"#;
    stops(source, "Vec");
}

#[test]
fn a_closure_can_fill_a_vector_of_its_type() {
    for (body, value) in [
        (
            r#"let mut v: Vec<str> = []; let g = |x| v.push(x); g("abc"); v[0].len()"#,
            "3",
        ),
        (
            "let mut v: Vec<f64> = []; let g = |x| v.push(x); g(2.5); g(2);
             if v[0] == 2.5 && v[1] == 2.0 { 7 } else { 8 }",
            "7",
        ),
        (
            "let mut v: Vec<u64> = []; let g = |x| v.push(x); g(6); g(true); v[0] * 10 + v[1]",
            "61",
        ),
        (
            r#"let mut v: Vec<str> = [];
               let g = |x| if 1 == 1 { let y = x; v.push(y); 1 } else { 0 };
               g("abc"); v[0].len()"#,
            "3",
        ),
        (
            r#"let g = |x| x; let r = g("abc"); let mut v: Vec<str> = []; v.push(r); v.push(g("de"));
               v[0].len() * 10 + v[1].len()"#,
            "32",
        ),
        (
            r#"let g = |x| if 1 == 1 { let mut v = [x]; v.push("de"); Str.len(v[0]) * 10 + Str.len(v[1]) }
                           else { 0 };
               g("abc")"#,
            "32",
        ),
        (
            r#"let mut v: Vec<str> = []; let g = |x| match x { let n => v.push(n) }; g("abc"); v[0].len()"#,
            "3",
        ),
        (
            r#"let g = |x| x; let mut v: Vec<str> = []; for y in [g("abc")] { v.push(y); } v[0].len()"#,
            "3",
        ),
        (
            r#"let g = |x| x; let w = [g("abc"), g("de")]; let mut v: Vec<str> = [];
               for y in w { let z = y; v.push(z); } v[0].len() * 10 + v[1].len()"#,
            "32",
        ),
        (
            r#"let mut v: Vec<str> = [];
               let g = |x| if 1 == 1 { let w = [x]; for y in w { v.push(y); } v.len() } else { 0 };
               g("abc") * 10 + v[0].len()"#,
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
            r#"let g = |x| if 1 == 1 { let mut v: Vec<u64> = []; v.push(x); v[0] } else { 0 }; g("abc")"#,
        ),
        (
            "Vec",
            "let g = |x| if 1 == 1 { let mut v: Vec<u64> = []; v.push(x); v[0] } else { 0 }; g(2.5)",
        ),
        (
            "Vec",
            r#"let mut v: Vec<u64> = []; let g = |x| v.push(x); g("abc"); v[0]"#,
        ),
        (
            "Vec",
            "let mut v: Vec<u64> = []; let g = |x| v.push(x); g(new P { n: 1, m: 2 }); v.len()",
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
            r#"let g = |x| x; let r = g("abc"); let mut v: Vec<u64> = []; v.push(r); v[0]"#,
        ),
        (
            "Vec<str>",
            "let mut v: Vec<str> = []; let g = |x| v.push(x); g(5); v.len()",
        ),
        (
            "Vec<f64>",
            r#"let mut v: Vec<f64> = []; let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
        (
            "Vec<u8>",
            r#"let mut v: Vec<u8> = []; let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
        (
            "Vec<f32>",
            r#"let mut v: Vec<f32> = []; let g = |x| v.push(x); g("abc"); v.len()"#,
        ),
        (
            "Vec",
            r#"let g = |x| if 1 == 1 { let v = [5, x]; v[1] } else { 0 }; g("abc")"#,
        ),
        (
            "Vec<str>",
            r#"let g = |x| if 1 == 1 { let v = [x, 5]; v.len() } else { 0 }; g("abc")"#,
        ),
    ] {
        // The checker knows what the closure gets at each call.
        let report = refused(&main_of(body), "TYPE_MISMATCH");
        assert!(report.contains(&format!("a `{vec}` holds ")), "{report}");
    }
}

#[test]
fn a_name_for_a_narrow_type_stores_elements_in_as_few_bytes() {
    const NAMES: &str = "type Byte = u8;
type Octet = Byte;
type Half = f32;
type Single = Half;
type Few = u8 where self < 100;
struct Held { b: Vec<Octet>, n: u64 }
struct Of<T> { v: Vec<T> }
fn size(v: Vec<Byte>) -> u64 { v.byte_size() }
fn same(v: Vec<u8>) -> Vec<Octet> { let mut w: Vec<Byte> = []; for x in v { w.push(x); } w }
fn own<Byte>(x: Byte) -> u64 { let v: Vec<Byte> = [x]; v.byte_size() }";
    let bytes = [
        (
            "let mut v: Vec<Byte> = []; v.push(7); v.push(200); v.byte_size() * 1000 + v[1]",
            2200,
        ),
        ("let v: Vec<Octet> = [1, 2, 3]; size(v)", 3),
        (
            "let mut v: Vec<Byte> = Vec.with_capacity(4); v.push(7); v.byte_size()",
            1,
        ),
        (
            "let h = new Held { b: [1, 2], n: 5 }; h.b.byte_size() + h.n",
            7,
        ),
        // As for `Of<u8>`: the elements of a `Vec<T>` take 8 bytes.
        (
            "let o: Of<Byte> = new Of<Byte> { v: [1, 2] }; o.v.byte_size()",
            16,
        ),
        (
            "let v: Vec<u8> = [4, 5]; let w = same(v); w.byte_size() * 10 + w[1]",
            25,
        ),
        // The parameter `Byte` of the function is not the name of the program.
        ("own(3)", 8),
        // A name with a condition of its own is another type.
        ("let v: Vec<Few> = [1, 2]; v.byte_size()", 16),
    ];
    agree_all(NAMES, "", &bytes);
    let singles = [
        ("let v: Vec<Half> = [0.1, 2.5]; v.byte_size()", 8),
        (
            "let mut v: Vec<Single> = []; v.push(0.1); if v[0] == 0.1 { 1 } else { v.byte_size() }",
            4,
        ),
        (
            "let v: Vec<Single> = [0.1]; let w: Vec<f32> = [0.1]; if v[0] == w[0] { 1 } else { 0 }",
            1,
        ),
    ];
    let source = engines::all_cases(NAMES, "", &singles);
    runs(&source, ALL, "3");
    runs(&source, &[&["run", "--jit"]], "3");
    agree_in(
        "module main
import lib;
fn main() -> u64 { let v: Vec<lib::Byte> = [1, 2]; v.byte_size() * 10 + lib::size(v) }",
        &[(
            "lib.ax",
            "module lib
pub type Byte = u8;
pub fn size(v: Vec<Byte>) -> u64 { v.byte_size() }",
        )],
        22,
    );
}
