//! A vector of structs gives the same values and faults on every engine, and leaves no
//! allocation. The compiled engines keep a vector for each field.
use crate::engines;
use crate::support;
use engines::{ENGINES, no_check, runs};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

/// What a program can do with elements. `A`, `B` and `C` are values of the type `T` of the field
/// `a`, and `k` makes 1, 2 and 3 of them.
const FORMS: &[(&str, u64)] = &[
    // Reads.
    (
        "let v = [new P { a: A, n: 4 }, new P { a: B, n: 5 }]; k(v[1].a) * 10 + v.get(0).n",
        24,
    ),
    (
        "let v = [new P { a: A, n: 4 }, new P { a: B, n: 5 }]; let p = v[1]; k(p.a) * 10 + p.n",
        25,
    ),
    ("let v = [new P { a: C, n: 4 }]; let x: T = v[0].a; k(x)", 3),
    (
        "let v = [new Q { p: new P { a: B, n: 4 }, m: 6 }]; let q = v[0]; k(v[0].p.a) * 100 + k(q.p.a) * 10 + q.m",
        226,
    ),
    // A write computes all new values before it stores the first one.
    (
        "let mut v = [new P { a: A, n: 4 }, new P { a: B, n: 5 }]; v[0] = new P { n: v[1].n, a: v[1].a }; v[1] = new P { a: C, n: v[0].n + 1 }; at(v, 0) * 100 + at(v, 1)",
        2536,
    ),
    (
        "let mut v = [new D { a: A, b: B }]; v[0] = new D { a: v[0].b, b: v[0].a }; k(v[0].a) * 10 + k(v[0].b)",
        21,
    ),
    (
        "let mut v: Vec<P> = Vec.new(); v.push(new P { a: A, n: 4 }); v.push(v[0]); let p = v[1]; v.set(0, new P { a: B, n: 9 }); v.push(p); at(v, 0) * 100 + at(v, 2)",
        2914,
    ),
    (
        "let mut v = [new P { a: A, n: 4 }]; let mut p = v[0]; p.a = C; p.n += 3; let was = at(v, 0); v[0] = p; was * 100 + at(v, 0)",
        1437,
    ),
    (
        "let mut v = Vec<P>.new(); for i in 0..5 { v.push(new P { a: if i == 3 { B } else { A }, n: v.len() }); } at(v, 3) * 100 + at(v, 4)",
        2314,
    ),
    // A loop over the elements sees the vector as it was.
    (
        "let v = mk(3); let mut s = 0; for p in v { s = s * 10 + k(p.a) + p.n; } s",
        234,
    ),
    (
        "let mut v = mk(3); let mut s = 0; for p in v { v[2] = new P { a: C, n: 9 }; v.push(p); s = s * 10 + k(p.a) + p.n; } s * 100 + at(v, 2)",
        23439,
    ),
    (
        "let mut v = mk(3); let mut i = 0; for p in v { v[i] = new P { a: C, n: p.n }; i += k(p.a); } at(v, 0) + at(v, 2)",
        64,
    ),
    (
        "let read_v = mk(4); let mut s = 0; for i in 0..read_v.len() { if i == 1 { continue; } if i == 3 { break; } s += at(read_v, i); } s",
        24,
    ),
    // Arguments and results.
    (
        "let mut x = 3; tens(x, [new P { a: A, n: next(mut x) }]) * 10 + x",
        344,
    ),
    ("sum(mk(3)) * 100 + sum([new P { a: C, n: 4 }])", 303),
    (
        "let mut v = mk(1); add(mut v, C); add(mut v, B); at(v, 1) * 100 + at(v, 2)",
        3727,
    ),
    (
        "let v = mk(2); let p = first(v); k(p.a) * 100 + v[0].plus(v)",
        104,
    ),
    (
        "let v = either(0, 3); let w = either(1, 3); let u = either(2, 3); v.len() * 100 + w.len() * 10 + u.len()",
        313,
    ),
    (
        "let c = mk(2).len(); let v = if c == 2 { mk(3) } else { [new P { a: C, n: 1 }] }; let w = match c { 0 => mk(1), let n => mk(n + 2) }; v.len() * 10 + w.len()",
        34,
    ),
    (
        "let v = mk(2); let f = |i| k(v[i].a) * 10 + v[i].n; f(0) * 100 + f(1)",
        1112,
    ),
    // Other variables with the same name.
    (
        "let v = mk(2); let x = at(v, 1); if x > 0 { let v = [new D { a: B, b: C }]; if k(v[0].b) == 0 { return 0; } } let v = [7, 8]; v[0] * 100 + x",
        712,
    ),
    (
        "let v = mk(2); let p = [new D { a: C, b: B }]; let mut s = 0; for p in v { s += p.n; } s * 10 + k(p[0].a)",
        33,
    ),
    (
        "let v = mk(2); let mut s = 0; for p in v { s = s * 10 + match new E.X { n: 6 } { E.X as item => item.n, E.Y => k(p.a) }; } s",
        66,
    ),
];

const ITEMS: &str = "
type Num = u64;
struct P { a: T, n: u64 }
struct D { a: T, b: T }
struct Q { p: P, m: u64 }
enum E { X { n: u64 }, Y }
impl P { fn plus(self, v: Vec<P>) -> u64 { k(self.a) + k(v[1].a) + v[1].n } }
fn k(x: T) -> u64 { if IS_A { 1 } else { if IS_B { 2 } else { 3 } } }
fn mk(n: u64) -> Vec<P> { let mut v = Vec<P>.new(); for i in 0..n { v.push(new P { a: A, n: i + 1 }); } v }
fn at(v: Vec<P>, i: u64) -> u64 { k(v[i].a) * 10 + v[i].n }
fn first(v: Vec<P>) -> P { v[0] }
fn sum(v: Vec<P>) -> u64 { let mut s = 0; for p in v { s += k(p.a); } s }
fn add(mut v: Vec<P>, x: T) { v.push(new P { a: x, n: 7 }); }
fn next(mut x: Num) -> u64 { x += 1; x }
fn tens(x: Num, v: Vec<P>) -> u64 { x * 10 + v[0].n }
fn either(c: u64, n: u64) -> Vec<P> { let x = mk(n); if c == 0 { return x; } let y = mk(1); if c == 1 { y } else { x } }
";

/// `source` with other text for some of its words.
fn with_words(source: &str, words: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let end = match rest.find(|c| !is_word(c)) {
            Some(0) => first.len_utf8(),
            Some(end) => end,
            None => rest.len(),
        };
        let (word, after) = rest.split_at(end);
        let new = words.iter().find(|(name, _)| *name == word);
        out += new.map_or(word, |(_, text)| text);
        rest = after;
    }
    out
}

/// The numbers that a program prints.
fn printed(source: &str, args: &[&str]) -> Vec<u64> {
    let (out, _) = cli(source, args, 0);
    out.lines().filter_map(|line| line.parse().ok()).collect()
}

#[test]
fn every_form_works_with_every_type_of_field() {
    let mut functions = String::new();
    let mut main = String::new();
    for (nth, (body, _)) in FORMS.iter().enumerate() {
        functions += &format!("fn case_{nth}() -> u64 {{ {body} }}\n");
        main += &format!(
            "let live_{nth} = Mem.live_allocs(); let got_{nth} = case_{nth}();
             let left_{nth} = Mem.live_allocs(); Console.print(got_{nth});
             if left_{nth} != live_{nth} {{ Console.print({nth}999999); }}\n"
        );
    }
    let source = format!(
        "module m\n{ITEMS}{functions}fn main() -> u64 uses {{ Console, Mem }} {{ {main} 0 }}"
    );
    let expected: Vec<u64> = FORMS.iter().map(|(_, value)| *value).collect();
    for [ty, a, b, c, is_a, is_b] in [
        ["u64", "7", "8", "18446744073709551615", "x == A", "x == B"],
        ["i64", "-9", "-1", "4", "x < -5", "x < 0"],
        ["f64", "-0.5", "0.25", "3.0", "x < 0.0", "x < 1.0"],
        [
            "str",
            "\"\"",
            "\"b\"",
            "\"a longer text\"",
            "x == A",
            "x == B",
        ],
        ["bool", "true", "false", "false", "x", "false"],
    ] {
        let words = [("T", ty), ("IS_A", is_a), ("IS_B", is_b)];
        let source = with_words(&source, &words);
        let source = with_words(&source, &[("A", a), ("B", b), ("C", c)]);
        let values = printed(&source, &["run"]);
        // Only two values have the type `bool`.
        if ty != "bool" {
            assert_eq!(values, expected, "{ty}");
        }
        for args in ENGINES[1..].iter().chain([&LLVM]) {
            assert_eq!(printed(&source, args), values, "{ty}: {args:?}");
        }
    }
}

#[test]
fn columns_belong_to_one_vector_and_one_field() {
    let programs = [
        ("struct Ball { v_x: u64, id: u64 }
          struct Wall { x: u64, id: u64 }
          fn main() -> u64 { let p = [new Ball { v_x: 1, id: 0 }]; let p_v = [new Wall { x: 2, id: 0 }]; p[0].v_x * 10 + p_v[0].x }", "12"),
        ("struct I { c: u64 }
          struct S { b__c: u64, b: I }
          fn main() -> u64 { let s = [new S { b__c: 1, b: new I { c: 3 } }]; s[0].b__c * 10 + s[0].b.c }", "13"),
        ("struct P { a: u64, b: u64 }
          fn next(mut c: u64) -> u64 { c = c + 1; c }
          fn main() -> u64 { let mut c = 0; let mut v = Vec<P>.new(); v.push(new P { b: next(mut c), a: next(mut c) }); v[0].a * 10 + v[0].b }", "21"),
        ("struct P { a: u64, b: u64 }
          fn made(mut p: P) -> Vec<P> { p.a = 7; [new P { a: 1, b: 2 }] }
          fn tens(p: P, v: Vec<P>) -> u64 { p.a * 10 + v[0].b }
          fn main() -> u64 { let mut p = new P { a: 1, b: 2 }; tens(p, made(mut p)) * 10 + p.a }", "127"),
        ("struct P { a: u64, b: u64 }
          fn main() -> u64 { let c = 1; let v = if c == 1 { [new P { a: 1, b: 2 }] } else { [new P { a: 3, b: 4 }] }; v[0].a * 10 + v[0].b }", "12"),
    ];
    for (source, value) in programs {
        let source = format!("module m\n{source}");
        runs(&source, ENGINES, value);
        runs(&source, &[LLVM], value);
    }
    for condition in ["v == w", "v != w", "v == mk()", "mk() == mk()"] {
        let source = format!(
            "module m
             struct P {{ a: u64, b: u64 }}
             fn mk() -> Vec<P> {{ [new P {{ a: 1, b: 2 }}] }}
             fn main() -> u64 {{ let v = mk(); let w = mk(); if {condition} {{ 1 }} else {{ 0 }} }}"
        );
        no_check(
            &source,
            "CONTAINER_EQUALITY",
            "cannot compare the contents of two Vec<P> values",
        );
    }
}

#[test]
fn an_argument_beside_a_new_vector_is_dropped_once() {
    let source = "module m
struct Inner { id: u64 }
impl Drop for Inner { fn drop(self) uses { Console } { Console.print(self.id); } }
struct Outer { inner: Inner, n: u64 }
struct P { a: u64, b: u64 }
fn tens(o: Outer, v: Vec<P>) -> u64 { o.n * 10 + v[0].b }
fn main() -> u64 uses { Console } {
    let o = new Outer { inner: new Inner { id: 77 }, n: 1 };
    tens(o, [new P { a: 1, b: 2 }])
}";
    for args in ENGINES.iter().chain([&LLVM]) {
        assert_eq!(printed(source, args), [77], "{args:?}");
    }
}

#[test]
fn an_unused_field_or_element_still_faults() {
    let programs = [
        ("let v = [new P { a: 1, b: 10 / z }]; v[0].a", "div"),
        (
            "let mut v = Vec<P>.new(); v.push(new P { a: 1, b: z - 1 }); v[0].a",
            "underflow",
        ),
        ("let v = [new F { a: 1, f: 1.5 + (10 / z) }]; v[0].a", "div"),
        (
            "let v = [new P { a: 1, b: 2 }]; let p = v[z + 1]; if z + 1 < v.len() { p.a } else { 0 }",
            "out of bounds",
        ),
        (
            "let v = [new P { a: 1, b: 2 }]; let p = v[z + 1]; 7",
            "out of bounds",
        ),
        (
            "let mut v = [new P { a: 1, b: 2 }]; v[z + 1] = new P { a: 3, b: 4 }; 7",
            "out of bounds",
        ),
    ];
    for (body, fault) in programs {
        let source = format!(
            "module m
             struct P {{ a: u64, b: u64 }}
             struct F {{ a: u64, f: f64 }}
             fn f(z: u64) -> u64 {{ {body} }}
             fn main() -> u64 {{ f(0) }}"
        );
        for args in ENGINES.iter().chain([&LLVM]) {
            let exit = match (args[1..].first(), fault) {
                (None | Some(&"--jit"), _) => 1,
                (_, "out of bounds") => 102,
                _ => 101,
            };
            let (out, err) = cli(&source, args, exit);
            assert!((out + &err).contains(fault), "{args:?}: {body}");
        }
    }
}

#[test]
fn a_use_that_columns_cannot_do_names_its_line() {
    let programs = [
        // A copy has columns of its own, so a new value for `v` does not change it.
        (
            "v = [new P { a: 3, b: 4 }];\n v[0].a * 10 + w[0].a",
            "31",
            true,
        ),
        ("replace(mut v);\n v[0].a * 10 + w[0].a", "31", true),
        ("tens(|y| y + x, made(mut x))", "12", false),
    ];
    for (body, value, has_columns) in programs {
        let source = format!(
            "module m
struct P {{ a: u64, b: u64 }}
fn replace(mut v: Vec<P>) {{ v = [new P {{ a: 3, b: 4 }}]; }}
fn made(mut x: u64) -> Vec<P> {{ x = 7; [new P {{ a: 1, b: 2 }}] }}
fn tens(f: fn(u64) -> u64, w: Vec<P>) -> u64 {{ f(0) * 10 + w[0].b }}
fn main() -> u64 {{
    let mut v = [new P {{ a: 1, b: 2 }}];
    let w = v.clone(); let mut x = 1;
    {body}
}}"
        );
        runs(&source, &ENGINES[..1], value);
        if has_columns {
            runs(&source, &[LLVM], value);
            continue;
        }
        let (_, err) = cli(&source, LLVM, 1);
        assert!(err.contains("line 9: only the interpreter runs"), "{err}");
    }
}

#[test]
fn the_memory_profile_counts_unused_columns_for_each_vector() {
    let source = "module m
struct P { a: u64, b: u64, c: u64 }
struct Q { a: u64, b: u64 }
fn main() -> u64 {
    let mut n = 0;
    if n == 0 { let mut v = Vec<P>.new(); v.push(new P { a: 1, b: 2, c: 3 }); n += v[0].a; }
    if n == 1 { let mut v = Vec<Q>.new(); v.push(new Q { a: 1, b: 2 }); n += v[0].a + v[0].b; }
    let mut read_v = Vec<P>.new();
    read_v.push(new P { a: 1, b: 2, c: 3 });
    n + read_v[0].c
}";
    let profile = axiom::mem_profile::profile_memory_source(source, false).unwrap();
    assert_eq!(profile.soa_dead_cols_eliminated, 4);
}
