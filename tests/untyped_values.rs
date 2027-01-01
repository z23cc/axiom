//! A value keeps its type in a vector literal and in a closure, also when the program does not
//! write the type, on every engine.
use crate::engines;
use crate::support;
use engines::{ALL, ENGINES, agree, agree_all, no_check, refused, runs, wasm_gives};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const FNS: &str = r#"
struct P { s: str, n: u64, f: f64, i: i64 }
struct Names { all: Vec<str>, n: u64 }
struct Shop { prices: Vec<Price> }
enum E { A { s: str }, B }
type Name = str;
type Price = f64;
fn p() -> P { new P { s: "six", n: 6, f: 1.5, i: -3 } }
fn id(s: str) -> str { s }
fn name() -> Name { "nine" }
fn price() -> Price { 2.25 }
fn prices() -> Vec<Price> { [1.0, price()] }
fn last(v: Vec<Price>) -> Price { v[v.len() - 1] }
fn odd(n: u64) -> f64 { if n % 2 == 1 { 1.5 } else { 2.5 } }
fn half(x: f64) -> f64 { x / 2.0 }
fn more(mut p: P) { p.n += 1; }
fn total(v: Vec<f64>) -> f64 { let mut sum = 0.0; for x in v { sum += x; } sum }
fn size(v: Vec<u64>) -> u64 { v.len() }
fn size_of(v: Vec<str>) -> u64 { v.len() }
fn grow(mut v: Vec<u64>) -> u64 { v.push(7); 1 }
fn words() -> Vec<str> { let mut v: Vec<str> = []; v.push("ab"); v.push("cd"); v }
fn text(f: fn(u64) -> str) -> str { f(1) }
fn of_text(f: fn(str) -> str) -> str { f("7") }
fn both(f: fn(u64) -> str, g: fn(u64) -> str) -> str { f"{f(1)}{g(2)}" }
fn number(f: fn(u64) -> u64) -> u64 { let t = 5; f(t) }
fn number_of(t: u64, f: fn(u64) -> u64) -> u64 { f(t) }
fn float(f: fn(f64) -> f64) -> f64 { f(2.5) }
fn signed(f: fn(i64) -> i64) -> i64 { f(-2) }
"#;

/// In one program, checks that a function with each type and body returns the value.
fn all_give(cases: &[(&str, &str, &str)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (ty, body, _))| {
            let uses = if body.contains("Mem.") {
                " uses { Mem }"
            } else {
                ""
            };
            format!("fn case_{nth}() -> {ty}{uses} {{ {body} }}\n")
        })
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, _, value))| {
            let call = format!("case_{nth}()");
            let holds = match &*value.to_string() {
                "true" => call,
                "false" => format!("!{call}"),
                value => format!("{call} == {value}"),
            };
            format!("if {holds} {{ ok += 1; }} else {{ return 1{nth}000; }}\n")
        })
        .collect();
    let uses = if bodies.contains("Mem.") {
        " uses { Mem }"
    } else {
        ""
    };
    let source =
        format!("module m\n{FNS}{bodies}fn main() -> u64{uses} {{ let mut ok = 0; {checks} ok }}");
    let ok = cases.len().to_string();
    runs(&source, ENGINES, &ok);
    runs(&source, &[LLVM], &ok);
}

/// Checks that a function with the type and the body has the error `code`.
fn refuses(ty: &str, body: &str, code: &str, words: &str) {
    let source = format!("module m\n{FNS}fn main() -> {ty} {{ {body} }}");
    no_check(&source, code, words);
}

#[test]
fn a_vector_literal_holds_strings_without_a_written_type() {
    all_give(&[
        (
            "str",
            r#"let s = "a"; let v = [s, "b"]; f"{v[0]}{v[1]}""#,
            r#""ab""#,
        ),
        (
            "str",
            r#"let s = f"{11}"; let v = [s]; f"{v[0]}""#,
            r#""11""#,
        ),
        (
            "str",
            r#"let p = p(); let v = [p.s, p.s]; f"{v[1]}""#,
            r#""six""#,
        ),
        ("str", r#"let v = [id("b")]; f"{v[0]}""#, r#""b""#),
        (
            "str",
            r#"let v = [" b ".trim_ascii()]; let t = v[0]; f"{t}""#,
            r#""b""#,
        ),
        (
            "str",
            r#"let a = words(); let v = [a[1], a[0]]; f"{v[0]}{v[1]}""#,
            r#""cdab""#,
        ),
        (
            "str",
            r#"let n = p().n; let v = [if n > 1 { "8" } else { "9" }]; f"{v[0]}""#,
            r#""8""#,
        ),
        (
            "str",
            r#"let n = p().n; let v = [match n { 6 => id("y"), _ => "z" }]; f"{v[0]}""#,
            r#""y""#,
        ),
        (
            "str",
            r#"let e = new E.A { s: "e" }; let v = [match e { E.A as a => a.s, E.B => "z" }]; f"{v[0]}""#,
            r#""e""#,
        ),
        (
            "str",
            r#"let mut m: Map<u64, str> = Map<u64, str>.new(); m[1] = id("mm"); let v = [m.get_or(1, "")]; f"{v[0]}""#,
            r#""mm""#,
        ),
        (
            "str",
            r#"let s = id("a"); let mut v = [s]; v.push("b"); f"{v[0]}{v[1]}""#,
            r#""ab""#,
        ),
        (
            "str",
            r#"let p = p(); let v = if p.n > 1 { [p.s] } else { ["n"] }; f"{v[0]}""#,
            r#""six""#,
        ),
        // The literal has no name.
        (
            "str",
            r#"let p = p(); ([p.s, id("8"), f"{p.n}"]).join(",")"#,
            r#""six,8,6""#,
        ),
        (
            "str",
            r#"let p = p(); let w = new Names { all: [p.s, p.s], n: 1 }; f"{w.all[1]}""#,
            r#""six""#,
        ),
        (
            "str",
            r#"let p = p(); let mut out = ""; for x in [p.s, id("k")] { out = f"{out}{x}"; } out"#,
            r#""sixk""#,
        ),
        (
            "u64",
            r#"let s = "11"; let v = [s, s]; v[0].parse_u64().unwrap_or(0) + v[1].len()"#,
            "13",
        ),
        (
            "str",
            r#"let v = [taint("t")]; sanitize(f"{v[0]}")"#,
            r#""t""#,
        ),
        // The new `v` is made out of the one that it hides.
        (
            "str",
            r#"let v = words(); let v = [v[1], v[0], "x"]; f"{v[0]}{v[1]}{v.len()}""#,
            r#""cdab3""#,
        ),
        (
            "str",
            r#"let x = p().s; let x = [x, "b"]; let x = [x[1]]; f"{x[0]}{x.len()}""#,
            r#""b1""#,
        ),
    ]);
}

#[test]
fn a_vector_literal_of_an_alias_holds_what_the_alias_stands_for() {
    all_give(&[
        (
            "str",
            r#"let v = [name(), "x"]; f"{v[0]}{v[1]}""#,
            r#""ninex""#,
        ),
        // The checker takes the element for a string, too.
        (
            "str",
            r#"let v = [name()]; let t = v[0]; if t == "nine" { t } else { "no" }"#,
            r#""nine""#,
        ),
        ("f64", "let v = [price(), 1.0]; v[0]", "2.25"),
        // The program writes a type with the alias.
        (
            "f64",
            "let v: Vec<Price> = [price(), 1.0]; v[0] + v[1]",
            "3.25",
        ),
        ("f64", "let v: Vec<Price> = [1.5]; v[0]", "1.5"),
        (
            "str",
            r#"let v: Vec<Name> = [name(), "x"]; f"{v[0]}{v[1]}""#,
            r#""ninex""#,
        ),
        (
            "f64",
            "let v = prices(); let w = new Shop { prices: [price()] }; v[1] + w.prices[0]",
            "4.5",
        ),
        ("f64", "last([price(), 1.5])", "1.5"),
    ]);
}

#[test]
fn a_vector_literal_holds_floats_without_a_written_type() {
    all_give(&[
        ("f64", "let p = p(); let v = [p.f, 2.5]; v[0] + v[1]", "4.0"),
        ("f64", "let x = half(3.0); let v = [x]; v[0]", "1.5"),
        ("f64", "let p = p(); total([p.f, half(3.0), 1.0])", "4.0"),
        (
            "f64",
            "let p = p(); let mut sum = 0.0; for x in [p.f, 2.0] { sum += x; } sum",
            "3.5",
        ),
        // The elements of these are words.
        ("u64", "let p = p(); let v = [p.n, 1]; v[0] + v[1]", "7"),
        (
            "u64",
            r#"let v = ["abc".len(), words().len()]; v[0] + v[1]"#,
            "5",
        ),
        ("u64", "let mut v = []; v.push(p().n); v[0]", "6"),
        ("u64", "let v = [[1, 2].len(), 2]; v[0]", "2"),
    ]);
}

#[test]
fn a_function_gets_what_its_closure_captures() {
    all_give(&[
        ("str", r#"let t = p().s; text(|x| f"{x}{t}")"#, r#""1six""#),
        (
            "str",
            r#"let v = words(); let t = v[1]; text(|x| t)"#,
            r#""cd""#,
        ),
        (
            "str",
            r#"let t = name(); text(|x| f"{x}{t}")"#,
            r#""1nine""#,
        ),
        (
            "str",
            r#"let mut out = ""; for y in words() { let r = text(|x| f"{x}{y}"); out = f"{out}{r}"; } out"#,
            r#""1ab1cd""#,
        ),
        (
            "str",
            r#"let mut out = ""; for y in ["a", "b"] { let r = of_text(|x| f"{x}{y}"); out = f"{out}{r}"; } out"#,
            r#""7a7b""#,
        ),
        (
            "str",
            r#"let e = new E.A { s: "e" }; let t = match e { E.A as a => a.s, E.B => "z" }; text(|x| t)"#,
            r#""e""#,
        ),
        (
            "str",
            r#"let e = new E.A { s: "e" }; match e { E.A as a => text(|x| f"{x}{a.s}"), E.B => "z" }"#,
            r#""1e""#,
        ),
        (
            "str",
            r#"let a = p().s; let b = id("b"); both(|x| f"{x}{a}", |y| f"{b}{y}")"#,
            r#""1sixb2""#,
        ),
        // The whole struct, a vector, and what another call with a closure returns.
        (
            "str",
            r#"let p = p(); text(|x| f"{x}{p.s}{p.n}")"#,
            r#""1six6""#,
        ),
        (
            "str",
            r#"let v = words(); let r = text(|x| v[x]); f"{r}{v.len()}""#,
            r#""cd2""#,
        ),
        (
            "str",
            r#"let t = text(|x| f"{x}a"); text(|x| f"{x}{t}")"#,
            r#""11a""#,
        ),
        (
            "str",
            r#"let g = |x| f"{x}g"; let u = g(3); text(|x| f"{x}{u}")"#,
            r#""13g""#,
        ),
        ("f64", "let t = p().f; float(|x| x + t)", "4.0"),
        ("i64", "let t = p().i; signed(|x| x + t)", "-5"),
        ("str", r#"let t = p().i; text(|x| f"{x}{t}")"#, r#""1-3""#),
        (
            "str",
            r#"let t = p().n > 2; text(|x| f"{x}{t}")"#,
            r#""1true""#,
        ),
    ]);
}

#[test]
fn a_closure_in_a_variable_has_the_types_of_what_it_uses() {
    all_give(&[
        (
            "str",
            r#"let t = p().s; let g = |x| f"{x}{t}"; g(2)"#,
            r#""2six""#,
        ),
        (
            "str",
            r#"let g = |x| f"{x}!"; let r = g(2); f"{r}""#,
            r#""2!""#,
        ),
        (
            "str",
            r#"let p = p(); let g = |x| p.s; let r = g(2); f"{r}""#,
            r#""six""#,
        ),
        (
            "str",
            r#"let t = p().s; let g = |x| if x > 1 { t } else { "z" }; let r = g(2); f"{r}""#,
            r#""six""#,
        ),
        (
            "str",
            r#"let v = words(); let g = |x| v[x]; let r = g(1); f"{r}""#,
            r#""cd""#,
        ),
        ("u64", "let v = words(); let g = |x| v.len() + x; g(1)", "3"),
        (
            "str",
            r#"let a = p().s; let b = id("b"); let g = |x, y| f"{a}{x}{b}{y}"; let r = g(1, 2); f"{r}""#,
            r#""six1b2""#,
        ),
        ("f64", "let t = p().f; let g = |x| x * t; g(2.0)", "3.0"),
        ("f64", "let p = p(); let g = |x| p.f * 2.0; g(1)", "3.0"),
        (
            "i64",
            "let t = p().i; let g = |x| I64.from_bits(x) + t; g(1)",
            "-2",
        ),
        (
            "str",
            r#"let t = p().i; let g = |x| I64.from_bits(x) + t; let r = g(1); f"{r}""#,
            r#""-2""#,
        ),
    ]);
    refuses(
        "i64",
        "let t = p().i; let g = |x| x + t; g(1)",
        "SIGN_MISMATCH",
        "`x` has the type u64",
    );
}

/// What the body gives, or what it captures, does not say what the parameters are.
#[test]
fn the_parameters_of_a_closure_have_the_types_of_the_arguments() {
    all_give(&[
        (
            "str",
            r#"let g = |x| f"{x}!"; let r = g("a"); let t = g(2); let u = g(1.5); f"{r}{t}{u}""#,
            r#""a!2!1.5!""#,
        ),
        (
            "str",
            r#"let g = |x| x + x; let r = g(1.25); let t = g(-4); f"{r} {t}""#,
            r#""2.5 -8""#,
        ),
        (
            "str",
            r#"let g = |x| x / 2; let r = g(-5); f"{r}""#,
            r#""-2""#,
        ),
        (
            "bool",
            "let t = p().i; let g = |x| I64.from_bits(x) > t; g(3)",
            "true",
        ),
        ("f64", "let t = p().f; let g = |x| (x / 2) * t; g(3)", "1.5"),
        ("f64", "let g = |n| odd((n / 2) * 2 - 1); g(3)", "1.5"),
        (
            "f64",
            "let v = [1.5, 2.5, 3.5, 4.5]; let g = |i| v[(i / 2) * 2]; g(3)",
            "3.5",
        ),
        ("f64", "let g = |n| odd(n); g(9007199254740993)", "1.5"),
        // A closure gives its parameter to another one, and a pipeline gives an element.
        (
            "str",
            r#"let g = |x| f"{x}!"; let h = |x| g(x); let r = h("a"); let t = h(2); f"{r}{t}""#,
            r#""a!2!""#,
        ),
        (
            "u64",
            r#"let x = "abc"; let g = |y| y / 2; let v = [3, 5]; v.map(|x| g(x)).sum() + v.map(g).sum() + x.len()"#,
            "9",
        ),
    ]);
    refuses(
        "bool",
        "let t = p().i; let g = |x| x > t; g(3)",
        "SIGN_MISMATCH",
        "`x` has the type u64",
    );
}

#[test]
fn a_vector_literal_holds_what_a_closure_makes_of_its_arguments() {
    all_give(&[
        (
            "str",
            r#"let g = |x| x; let s = g("ab"); let v = [s, g("c")]; f"{v[0]}{v[1]}""#,
            r#""abc""#,
        ),
        (
            "str",
            r#"let g = |x| x; let h = |y| g(y); let v = [h("ab")]; f"{v[0]}""#,
            r#""ab""#,
        ),
        (
            "str",
            r#"let g = |x, y| y; let v = [g(2, "ab")]; f"{v[0]}""#,
            r#""ab""#,
        ),
        (
            "str",
            r#"let g = |x| x + x; let v = [g(1.25)]; f"{v[0]}""#,
            r#""2.5""#,
        ),
        (
            "str",
            r#"let g = |x| x; let v = [g(4)]; let w = [g(1.5)]; f"{v[0]} {w[0]}""#,
            r#""4 1.5""#,
        ),
        // The literal is in the closure.
        (
            "str",
            r#"let g = |x| if x == x { let v = [x, x]; v[1] } else { x }; let v = [g("ab")]; let r = g(2.5); let t = g(3); f"{v[0]} {r} {t}""#,
            r#""ab 2.5 3""#,
        ),
        (
            "str",
            r#"let g = |x| if x == x { let v = [x]; let w = [v[0], v[0]]; w[1] } else { x }; let r = of_text(g); f"{r}""#,
            r#""7""#,
        ),
        // A range from what a closure gives is a signed one.
        (
            "u64",
            "let g = |x| x + 1; let mut n = 0; for i in g(-4)..2 { n += 1; } n",
            "5",
        ),
    ]);
}

#[test]
fn a_closure_can_make_and_index_a_vector() {
    all_give(&[
        (
            "str",
            r#"let t = p().s; text(|x| ([t, f"{x}"]).join("-"))"#,
            r#""six-1""#,
        ),
        (
            "str",
            r#"let t = p().s; let k = 3; text(|x| if x > 0 { let u = f"{t}{x}"; let w = [u, t]; f"{w[0]}{w[1]}{k}" } else { t })"#,
            r#""six1six3""#,
        ),
        (
            "u64",
            r#"let p = p(); let v = [1, 2, 3]; v.map(|x| x + ([p.s, f"{x}"]).join("-").len()).sum()"#,
            "21",
        ),
        (
            "u64",
            "let v = [10, 20, 30]; let at = [0, 2]; at.map(|i| v[i]).sum()",
            "40",
        ),
        (
            "u64",
            r#"let p = p(); let v = [1, 2]; v.fold(0, |a, x| a + x + p.s.len())"#,
            "9",
        ),
        (
            "u64",
            r#"let v = [1, 2]; v.fold(0, |a, x| a + f"{x}{a}".parse_u64().unwrap_or(0))"#,
            "220",
        ),
        (
            "u64",
            "let v = [1, 2, 3]; v.map(|x| if x > 1 { let y = x * 2; y } else { x }).sum()",
            "11",
        ),
        (
            "u64",
            "let v = [1, 2, 3]; v.map(|x| match x { 1 => 5, let k => k + x }).sum()",
            "15",
        ),
        // `i` is not the variable of the loop.
        (
            "u64",
            "let v = [1, 0]; let mut sum = 0; for i in 0..v.len() { sum += v.map(|i| v[i]).sum() + i; } sum",
            "3",
        ),
    ]);
}

/// The loop keeps its own `i` below the length of its own `v`, and these are other ones.
#[test]
fn an_index_is_checked_when_its_name_or_the_one_of_its_vector_is_hidden() {
    for body in [
        "sum += v.map(|i| v[i]).sum();",
        "let i = 50; sum += v[i];",
        "let v = [i]; sum += v[1];",
        "let v = [v[0]]; sum += v[i];",
        "for i in 1..3 { sum += v[i]; }",
        "let i = match Some(9) { Some(index) => index, None => 0 }; sum += v[i];",
    ] {
        let source = format!(
            "module m\nfn main() -> u64 {{ let v = [1, 9]; let mut sum = 0; \
            for i in 0..v.len() {{ {body} }} sum }}"
        );
        for (args, exit) in ENGINES.iter().zip([1, 1]).chain([(&LLVM, 102)]) {
            cli(&source, args, exit);
        }
    }
}

#[test]
fn a_closure_keeps_the_value_from_where_it_is_made() {
    all_give(&[
        (
            "u64",
            "let t = 7; let g = |x| x + t; let t = 9; g(1) + t",
            "17",
        ),
        (
            "u64",
            "let mut t = 7; let g = |x| x + t; t = 9; g(1) + t",
            "17",
        ),
        (
            "u64",
            "let t = 7; let g = |x| x + t; let mut r = 0; if t > 1 { let t = 9; r = g(t); } r",
            "16",
        ),
        (
            "u64",
            "let t = 7; let g = |x| x + t; let h = |t| g(t) + t; h(1)",
            "9",
        ),
        (
            "u64",
            "let v = [1, 2]; let t = 7; let g = |x| x + t; v.map(|t| g(t)).sum()",
            "17",
        ),
        (
            "u64",
            "let t = 7; let g = |x| x + t; let t = 9; number(g) + t",
            "21",
        ),
        // Now the name stands for a value of another type.
        (
            "str",
            r#"let t = p().s; let g = |x| f"{x}{t}"; let t = 9; let r = g(t); f"{r}""#,
            r#""9six""#,
        ),
        (
            "str",
            r#"let t = p().s; let g = |x| f"{x}{t}"; let t = 9; let r = text(g); f"{r}{t}""#,
            r#""1six9""#,
        ),
        // `number` and `number_of` have a `t` of their own.
        ("u64", "let t = 7; number(|x| x + t)", "12"),
        ("u64", "let t = 7; number_of(1, |x| x + t)", "8"),
        ("u64", "let t = p().s; number(|x| x + t.len())", "8"),
        // The name of the closure stands for a number.
        (
            "u64",
            "let g = |x| x + 1; let g = g(4); let h = |y| y + g; h(2)",
            "7",
        ),
    ]);
}

#[test]
fn a_closure_keeps_the_vector_from_where_it_is_made() {
    all_give(&[
        (
            "u64",
            "let v = [4, 5]; let g = |x| v[0] + x; let v = [70]; g(1) + v[0]",
            "75",
        ),
        (
            "u64",
            r#"let v = [4, 5]; let g = |x| v[0] + x; let v = "s"; number(g) + v.len()"#,
            "10",
        ),
        (
            "str",
            r#"let v = words(); let g = |x| v[x]; let v = 5; let r = text(g); f"{r}{v}""#,
            r#""cd5""#,
        ),
        (
            "u64",
            "let v = [4, 5]; let g = |x| v[0] + x; let mut r = 0; for v in 0..3 { r += g(1) * v; } r",
            "15",
        ),
        (
            "u64",
            "let v = [4, 5]; let g = |x| v[0] + x; let mut r = 0; if v.len() > 1 { let v = 9; r = g(v); } r",
            "13",
        ),
        (
            "u64",
            "let v = [4, 5]; let g = |x| v[0] + x; let h = |v| g(v) + v; h(1)",
            "6",
        ),
        (
            "u64",
            "let mut r = 0; for i in 0..3 { let v = [i, 2]; let g = |x| v[0] + x; let v = i + 10; r += g(1) * v; } r",
            "68",
        ),
        // `v` stands for another vector from the second turn of the loop on.
        (
            "u64",
            "let mut v = [4, 5]; let g = |x| v.len() + x; let mut r = 0; for i in 0..3 { r = r * 10 + g(i); v = [i]; } r",
            "234",
        ),
        // The vector is the same one, and has a new element.
        (
            "u64",
            "let mut v = [4, 5]; let g = |x| v.len() + x; v.push(6); v[0] = 7; g(1)",
            "4",
        ),
        (
            "u64",
            "let mut v = [4]; let g = |x| v.len() + x; let mut r = 0; for i in 0..3 { v.push(i); r = r * 10 + g(1); } let v = 5; r + v",
            "350",
        ),
        // A loop frees the vectors of its turns.
        (
            "u64",
            "let before = Mem.live_allocs(); let mut r = 0; for i in 0..9 { let v = [i, 2]; let g = |x| v[1] + x; r += g(1); } r + Mem.live_allocs() - before",
            "27",
        ),
    ]);
}

/// `size(v)` in the loop is not the same value in each turn.
#[test]
fn a_loop_sees_what_a_closure_changes_in_a_captured_vector() {
    let each = |change: &str| {
        format!(
            "let mut v = [1]; {change} let mut r = 0; for i in 0..3 {{ g(i); r = r * 10 + size(v); }} r"
        )
    };
    let bodies = [
        each("let g = |x| v.push(x);"),
        each("let g = |x| v.push(x);").replace("size(v)", "v.len()"),
        each("let g = |x| grow(mut v);"),
        each("let h = |x| v.push(x); let g = |x| h(x);"),
        each("let g = |x| if x < 9 { grow(mut v); x } else { 0 };"),
        each("let h = |x| if x < 9 { v.push(x); x } else { 0 }; let g = h;"),
        each("let g = |x| if x < 9 { v.push(x); x } else { 0 };").replace("g(i)", "number_of(g(i), |x| x)"),
        each("let mut w = new Names { all: words(), n: 1 }; let g = |x| if x < 9 { w.all.push(\"a\"); x } else { 0 };")
            .replace("size(v)", "size_of(w.all) - 1"),
    ];
    let cases = bodies.each_ref().map(|body| ("u64", body.as_str(), "234"));
    all_give(&cases);
    let second_name = "let g = |x| if x < 9 { let mut u = v; u.push(x); x } else { 0 };";
    refuses("u64", &each(second_name), "CONTAINER_ALIAS", "'u' and 'v'");
    // The closure has a copy of the variable, and of the fields of the struct.
    all_give(&[
        (
            "u64",
            &each(&second_name.replace("= v;", "= v.clone();")),
            "111",
        ),
        (
            "u64",
            &each("let g = |x| if x < 9 { v = [x, x]; x } else { 0 };"),
            "111",
        ),
        (
            "u64",
            "let mut p = p(); let g = |x| if x < 9 { p.n += x; p.n } else { 0 }; g(1) * 100 + g(2) * 10 + p.n",
            "786",
        ),
    ]);
}

/// Like a function, a closure only borrows what it gets. It can return a container that it makes.
#[test]
fn a_closure_returns_only_new_containers() {
    for body in [
        "let g = |x| x; let c = g(v);",
        "let g = |x| x; g(v);",
        "let g = |x| x; let c = g([2, 3]);",
        "let g = |x| x; let h = |x| g(x); h(v);",
        "let g = |x| if 1 == 1 { let y = x; y } else { [2] }; g(v);",
        "let w = new Names { all: words(), n: 5 }; let g = |x| x; g(w);",
        "let g = |x| x; ap(v, g);",
        "ap(v, |x| x);",
    ] {
        let source = format!(
            "module m
             struct Names {{ all: Vec<str>, n: u64 }}
             fn words() -> Vec<str> {{ let mut v: Vec<str> = []; v.push(\"ab\"); v }}
             fn ap(v: Vec<u64>, h: fn(Vec<u64>) -> Vec<u64>) {{ let mut c = h(v); c.push(1); }}
             fn main() {{ let v = [1, 5]; {body} }}"
        );
        let report = refused(&source, "MVS_BORROW_ESCAPE_RETURN");
        assert!(report.contains("a closure can run many times"), "{report}");
    }
    // A second free would let the last vectors share memory with the ones before.
    let after = "let a = [7, 8]; let b = [3, 4]; c[0] * 1000 + v[1] * 100 + a[0] * 10 + b[1]";
    let bodies = [
        "let v = [1, 5]; let g = |x| [x, 1]; for i in 0..3 { let d = g(i); g(i); } let c = g(2);",
        "let v = [1, 5]; let g = |x| [x, 1]; let h = |x| g(x + 1); let c = h(1); h(1);",
        "let v = [1, 5]; let g = |x| [x, 1]; let c = if v[0] == 1 { g(2) } else { [2] };",
    ]
    .map(|code| format!("{code} {after}"));
    let cases = bodies.each_ref().map(|body| ("u64", body.as_str(), "2574"));
    all_give(&cases);
    for equality in [
        "let v = [1]; v == v",
        "let v = [1]; let w = [1]; v != w",
        "let g = |x| [x]; g(1) != g(1)",
        "let g = |x| [x]; let p = g(1); let q = g(1); p == q",
    ] {
        refuses("bool", equality, "CONTAINER_EQUALITY", "two Vec values");
    }
    all_give(&[
        (
            "bool",
            "let v = [1]; let w = [1]; v.len() == w.len() && v[0] == w[0]",
            "true",
        ),
        ("bool", "let g = |x| [x]; g(1)[0] != g(2)[0]", "true"),
    ]);
}

/// A closure can run many times, so it must not give away what it captures.
#[test]
fn a_closure_only_borrows_the_containers_that_it_captures() {
    let fns = r#"
struct H { v: Vec<u64> }
struct K { h: H }
enum E { A { v: Vec<u64> }, B }
fn keep(take v: Vec<u64>) -> Vec<u64> { v }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn some() -> E { new E.A { v: [1, 2] } }
fn made(f: fn(u64) -> Vec<u64>) -> u64 { let v = f(1); v.len() }
fn both(f: fn(u64) -> u64, take v: Vec<u64>) -> u64 { eat(take v) + f(1) }
impl H { fn both(self, f: fn(u64) -> u64, take v: Vec<u64>) -> u64 { eat(take v) + f(1) } }
"#;
    let program = |code: &str| {
        format!("module m\n{fns}fn main() -> u64 {{ let mut v = [1, 2]; {code} v.len() }}")
    };
    let returned = [
        "let g = |x| v; g(1);",
        "let g = |x| if x > 0 { [x] } else { v }; g(1);",
        "let g = |x| if x > 0 { let w = v; w } else { [x] }; g(1);",
        "let g = |x| if x > 0 { v.push(x); v } else { [x] }; g(1);",
        "let g = |x| match x { 0 => v, _ => [x] }; g(1);",
        "let h = new H { v: [1] }; let g = |x| h; g(1);",
        "made(|x| v);",
    ];
    let field = "let h = new H { v: [1] }; let g = |x| h.v; g(1);";
    let returned = returned.map(|code| (code, "MVS_BORROW_ESCAPE_RETURN"));
    for (code, error) in returned.into_iter().chain([(field, "DROP_ALIAS")]) {
        let report = refused(&program(code), error);
        assert!(report.contains("a closure can run many times"), "{report}");
    }
    let moved = [
        "let g = |x| new H { v }; g(1);",
        "let g = |x| new K { h: new H { v } }; g(1);",
        "let g = |x| new E.A { v }; g(1);",
        "let g = |x| keep(take v); g(1);",
        "let g = |x| eat(take v); g(1);",
        "made(|x| keep(take v));",
        "let w = v; let n = w.map(|x| eat(take v)).sum();",
        "let w = v; let n = w.filter(|x| if x > 0 { let h = new H { v }; true } else { false }).count();",
    ];
    for code in moved {
        let report = refused(&program(code), "MVS_MOVE_FROM_BORROW");
        assert!(report.contains("a closure can run many times"), "{report}");
    }
    // It cannot run after they are moved.
    let gone = [
        "eat(take w); g(1);",
        "g(eat(take w));",
        "let h = |x| g(x) + 1; eat(take w); h(1);",
        "let h = |x| if x > 0 { let k = |y| w[y]; k(x) } else { 0 }; eat(take w); h(1);",
        "if v[0] == 1 { eat(take w); } g(1);",
        "let u = if v[0] == 1 { w } else { [1] }; g(1);",
        "for i in 0..1 { eat(take w); } g(1);",
        "let h = new H { v: w }; g(1);",
        "eat(take w); both(g, take [1]);",
        "both(g, take w);",
        "both(|x| w[0] + x, take w);",
        "both(|x| g(x), take w);",
        "let h = new H { v: [1] }; h.both(|x| w[0] + x, take w);",
    ];
    let program_with =
        |code: &str| program(&format!("let w = [3, 4]; let g = |x| w[0] + x; {code}"));
    for code in gone {
        let report = refused(&program_with(code), "AFFINE_USE_AFTER_MOVE");
        assert!(
            report.contains("this closure uses a value that was moved"),
            "{report}"
        );
    }
    let code = "eat(take w); let n = v.map(g).sum();";
    refused(&program_with(code), "AFFINE_USE_AFTER_MOVE");
    // It can use them, and give away what it makes.
    let used = [
        "let w = [3]; let g = |x| w[0] + x; v.push(g(1)); eat(take w);",
        "let w = [3]; let g = |x| x + 1; eat(take w); v.push(g(1));",
        "let w = [3]; let g = |x| if x > 0 { let w = [x]; w[0] } else { 0 }; eat(take w); v.push(g(1));",
        "let w = [3]; let g = |x| w[0] + x; if v[0] == 1 { let w = [4]; eat(take w); } v.push(g(1));",
        "for i in 0..1 { let w = [3]; let g = |x| w[0] + x; v.push(g(1)); eat(take w); }",
        "let w = [3]; v.push(both(|x| v[0] + x, take w));",
        "let g = |x| if x > 0 { v.push(x); v.len() } else { v[0] }; g(5); g(0);",
        "let g = |x| if x > 0 { let mut w = [x]; w.push(v[1]); new H { v: w } } else { new H { v: [x] } }; g(1); g(0); v.push(1);",
        "v.push(made(|x| keep(take [x, v[0]])));",
        "v.push(made(|x| match some() { E.A as a => a.v, E.B => [x] }));",
    ];
    for code in used {
        runs(&program(code), ENGINES, "3");
        runs(&program(code), &[LLVM], "3");
    }
}

const VARIANTS: &str = "enum E { A { v: Vec<u64> }, P { x: u64 }, B }
typestate Pay { Pending { amount: u64 }, Settled { receipt: u64 } }
fn f(e: E) -> u64 { match e { E.A as a => a.v.len(), E.P as p => p.x, E.B => 0 } }";

#[test]
fn a_variant_literal_gives_each_field_once() {
    let missing = [
        ("'v' in variant literal 'E.A'", "f(new E.A { w: 3 })"),
        ("'v' in variant literal 'E.A'", "f(E.A)"),
        ("'v' in variant literal 'E.A'", "f(new E.A {})"),
        (
            "'y' in variant literal 'Two.P'",
            "let t = new Two.P { x: 1 }; 1",
        ),
        (
            "'value' in variant literal 'Option<u64>.Some'",
            "let o = new Option<u64>.Some { val: 41 }; o.unwrap_or(9) + 1",
        ),
        (
            "'value' in variant literal 'Result<u64,str>.Ok'",
            "let r = new Result<u64, str>.Ok { error: \"a\" }; r.unwrap_or(9)",
        ),
    ];
    let unknown = [
        ("'E.A' has no field 'w'", "f(new E.A { w: 3 })"),
        ("'E.B' has no field 'x'", "f(new E.B { x: 1 })"),
        (
            "'Two.P' has no field 'z'",
            "let t = new Two.P { x: 1, y: 2, z: 3 }; 1",
        ),
        (
            "'Option<u64>.Some' has no field 'val'",
            "let o = new Option<u64>.Some { val: 41 }; o.unwrap_or(9) + 1",
        ),
    ];
    // The value of a field that is not there is checked, too.
    let others = [
        (
            "DUPLICATE_FIELD",
            "duplicate field 'x' in variant literal 'E.P'",
            "f(new E.P { x: 1, x: 2 })",
        ),
        ("UNKNOWN_VAR", "'nope'", "f(new E.P { x: 1, z: nope })"),
        (
            "UNDECLARED_EFFECT",
            "'Clock'",
            "f(new E.P { x: 1, z: Clock.unix_seconds() })",
        ),
        (
            "INFO_FLOW_SECRET_LEAK",
            "Console.print",
            "f(new E.P { x: 1, z: Console.print(\"leak\", secret(5)) })",
        ),
    ];
    let missing = missing.map(|(words, body)| ("MISSING_FIELD", words, body));
    let unknown = unknown.map(|(words, body)| ("UNKNOWN_FIELD", words, body));
    for (code, words, body) in missing.into_iter().chain(unknown).chain(others) {
        let two = "enum Two { P { x: u64, y: u64 }, N }";
        let source = format!("module m\n{VARIANTS}\n{two}\nfn main() -> u64 {{ {body} }}");
        no_check(&source, code, words);
    }
}

#[test]
fn a_new_value_of_an_enum_moves_no_other_value() {
    for body in [
        "let other = new Pay.Settled { receipt: 9 }; 1",
        "let other = new Pay.Settled { receipt: 9 }; other.receipt",
        "let one = new Pay.Settled { receipt: 9 }; let two = new Pay.Settled { receipt: 8 }; one.receipt",
    ] {
        let source = format!(
            "module m\n{VARIANTS}\nfn lose(take p: Pay<Pending>) -> u64 {{ {body} }}
             fn main() -> u64 {{ lose(take new Pay.Pending {{ amount: 50 }}) }}"
        );
        no_check(&source, "LINEAR_UNCONSUMED_STATE", "'p'");
    }
    let two = "module m
         typestate Conn { Open { fd: u64 }, Closed }
         fn f(take a: Conn<Open>, take b: Conn<Open>) -> u64 { let done = Conn.Closed; 0 }";
    no_check(two, "LINEAR_UNCONSUMED_STATE", "'a'");
    let items = format!(
        "{VARIANTS}
         typestate Conn {{ Open {{ fd: u64 }}, Closed }}
         fn finish(take c: Conn<Open>) -> u64 {{ let done = Conn.Closed; 3 }}
         fn settle(take p: Pay<Pending>) -> Pay<Settled> {{ new Pay.Settled {{ receipt: p.amount + 1 }} }}
         fn close(take p: Pay<Pending>) -> Pay<Settled> {{ new Pay.Settled {{ receipt: 7 }} }}"
    );
    agree_all(
        &items,
        "",
        &[
            (
                "let a = Some(4); let b: Option<u64> = None; a.unwrap_or(0) + b.unwrap_or(0)",
                4,
            ),
            (
                "let a = Some(4); let b = Some(0); a.unwrap_or(0) + b.unwrap_or(0)",
                4,
            ),
            (
                "let a: Result<u64, str> = Ok(4); let b: Result<u64, str> = Err(\"x\"); a.unwrap_or(0) * 10 + b.unwrap_or(3)",
                43,
            ),
            (
                "let a = new E.P { x: 7 }; let b = E.B; let c = new E.A { v: [1, 2, 3] }; f(a) * 100 + f(b) * 10 + f(c)",
                703,
            ),
            (
                "let a = new E.P { x: 7 }; match a { E.P as p => f(E.B) + p.x, _ => 9 }",
                7,
            ),
            (
                "let a = new E.P { x: 7 }; let b = new E.P { x: f(a) + 1 }; f(b) * 10 + f(a)",
                87,
            ),
            (
                "let s = settle(take new Pay.Pending { amount: 50 }); s.receipt",
                51,
            ),
            (
                "let s = close(take new Pay.Pending { amount: 50 }); s.receipt",
                7,
            ),
            ("let c = new Conn.Open { fd: 1 }; finish(take c)", 3),
        ],
    );
}

const SUMS: &str = "struct P { n: u64, s: str }
type Small = u64 where self < 100;
fn add<T>(a: T, b: T) -> T { let mut s = a; s += b; s }";

#[test]
fn only_numbers_are_added_to_a_variable() {
    for (op, body) in [
        ("+=", "let mut s = \"abc\"; s += \"de\"; s.len()"),
        ("-=", "let mut s = \"abc\"; s -= \"c\"; s.len()"),
        (
            "+=",
            "let mut s = \"\"; for i in 0..3 { s += \"a\"; } s.len()",
        ),
        (
            "+=",
            "let g = |x| if x > 0 { let mut s = \"a\"; s += \"b\"; s.len() } else { 0 }; g(1)",
        ),
        ("+=", "let mut v = [1]; v += [2]; v.len()"),
        ("-=", "let mut v = [1, 2]; v -= [2]; v.len()"),
        ("+=", "let mut b = true; b += true; if b { 1 } else { 0 }"),
        (
            "+=",
            "let mut p = new P { n: 1, s: \"a\" }; p += new P { n: 2, s: \"b\" }; p.n",
        ),
        (
            "+=",
            "let mut p = new P { n: 1, s: \"a\" }; p.s += \"b\"; p.s.len()",
        ),
        ("+=", "let mut o = Some(1); o += Some(2); o.unwrap_or(0)"),
        ("+=", "let mut v = [\"a\"]; v[0] += \"z\"; v[0].len()"),
        (
            "+=",
            "let mut m = Map<u64, str>.new(); m.set(1, \"a\"); m[1] += \"b\"; m.len()",
        ),
        (
            "+=",
            "let mut m = Map<u64, Vec<u64>>.new(); m.set(1, [1]); m[1] += [2]; m.len()",
        ),
        (
            "+=",
            "let k = T.insert(\"a\"); T[k].s += \"b\"; T[k].s.len()",
        ),
    ] {
        let source = format!(
            "module m\n{SUMS}\ntable T {{ s: str }}\nfn main() -> u64 uses {{ T }} {{ {body} }}"
        );
        let words = format!("arithmetic '{op}' requires numeric operands");
        no_check(&source, "TYPE_MISMATCH", &words);
    }
    agree_all(
        SUMS,
        "",
        &[
            (
                "let mut n = 5; n += 3; n -= 1; let mut p = new P { n: 1, s: \"a\" }; p.n += n; let mut v = [1, 2]; v[1] += p.n;
                 let mut m = Map<u64, u64>.new(); m[1] = 5; m[1] = m.get_or(1, 0) - 2; v[1] * 10 + m.get_or(1, 0)",
                103,
            ),
            ("let mut f = 1.5; f += 2.0; f -= 0.5; let mut i: i64 = 3; i -= 5; if f == 3.0 && i == -2 { 1 } else { 0 }", 1),
            ("if add(1.5, 2.5) == 4.0 { add(3, 4) } else { 0 }", 7),
            ("let s: Small = 7; let mut n: u64 = 1; n += s; n", 8),
            ("let mut s = \"abc\"; s = f\"{s}de\"; s.len()", 5),
        ],
    );
    let column = "module m
         table T { n: u64 }
         fn main() -> u64 uses { T } { let k = T.insert(4); T[k].n += 3; T[k].n -= 1; T[k].n }";
    runs(column, ALL, "6");
}

#[test]
fn a_closure_keeps_the_struct_from_where_it_is_made() {
    all_give(&[
        (
            "str",
            r#"let p = p(); let g = |x| p.s; let p = 5; let r = g(1); f"{r}{p}""#,
            r#""six5""#,
        ),
        (
            "str",
            r#"let mut p = p(); let g = |x| p.s; p.s = "new"; let r = g(1); f"{r}{p.s}""#,
            r#""sixnew""#,
        ),
        (
            "u64",
            "let mut p = p(); let g = |x| p.n + x; let mut r = 0; while p.n < 9 { p.n += 1; r += g(1); } r",
            "21",
        ),
        (
            "u64",
            "let mut p = p(); let g = |x| p.n + x; more(mut p); g(1) + p.n",
            "14",
        ),
        (
            "u64",
            "let w = new Names { all: words(), n: 1 }; let g = |x| w.all.len() + x; let w = 5; g(1) + w",
            "8",
        ),
    ]);
}

/// Checks that `main` with each body returns the value, in a program of its own with the items.
fn each_gives(items: &str, cases: &[(&str, &str, u64)]) {
    for (own, body, value) in cases {
        let source = format!("module m\n{items}\n{own}\nfn main() -> u64 {{ {body} }}");
        agree(&source, *value);
    }
}

/// `E.B` in a tuple is an `E`, and not a type for this one variant.
#[test]
fn an_enum_in_a_tuple_or_from_a_generic_function_has_its_type() {
    let items = "enum E { A, B }
        fn n(e: E) -> u64 { match e { E.A => 1, E.B => 9 } }";
    each_gives(
        items,
        &[
            (
                "",
                "let e = E.A; let t = (5, e); let (a, b) = t; a * 10 + n(b)",
                51,
            ),
            ("", "let (a, b) = (5, E.B); a * 10 + n(b)", 59),
            (
                "fn g(x: u64) -> (u64, E) { (x, E.B) }",
                "let (a, b) = g(3); a * 10 + n(b)",
                39,
            ),
            (
                "fn g(c: bool) -> (u64, E) { if c { (1, E.A) } else { (2, E.B) } }",
                "let (a, b) = g(true); let (c, d) = g(false);
                 a * 1000 + n(b) * 100 + c * 10 + n(d)",
                1129,
            ),
            (
                "",
                "let e = E.B; let t = match e { E.A => (1, E.B), E.B => (2, e) };
                 let (a, b) = t; a * 10 + n(b)",
                29,
            ),
            (
                "",
                "let mut t = (1, E.A); t = (2, E.B); let (a, b) = t; a * 10 + n(b)",
                29,
            ),
            (
                "fn f(x: (u64, E), y: (E, E)) -> u64 {
                     let (a, b) = x; let (c, d) = y; a * 1000 + n(b) * 100 + n(c) * 10 + n(d)
                 }",
                "f((2, E.B), (E.A, E.B))",
                2919,
            ),
            (
                "",
                "let t = ((3, E.A), E.B); let (p, y) = t; let (a, x) = p;
                 a * 100 + n(x) * 10 + n(y)",
                319,
            ),
            (
                "struct S { t: (u64, E) }",
                "let s = new S { t: (4, E.B) }; let (a, b) = s.t; a * 10 + n(b)",
                49,
            ),
            (
                "enum F { X { v: u64 }, Y }
                 fn g(k: u64) -> (F, u64) { if k > 0 { (new F.X { v: k }, 1) } else { (F.Y, 2) } }
                 fn m(f: F) -> u64 { match f { F.X as x => x.v, F.Y => 7 } }",
                "let (a, b) = g(4); let (c, d) = g(0); m(a) * 1000 + b * 100 + m(c) * 10 + d",
                4172,
            ),
            (
                "fn pair<T, U>(x: T, y: U) -> (T, U) { (x, y) }",
                "let (a, b) = pair(4, E.B); a * 10 + n(b)",
                49,
            ),
            (
                "fn swap<T, U>(x: T, y: U) -> (U, T) { (y, x) }",
                "let (a, b) = swap(E.A, E.B); n(a) * 10 + n(b)",
                91,
            ),
            ("fn id<T>(x: T) -> T { x }", "n(id(E.B))", 9),
            (
                "struct Box<T> { v: T }",
                "let b = new Box<E> { v: E.B }; n(b.v)",
                9,
            ),
            ("", "let mut m = Map<u64, E>.new(); m[2] = E.B; n(m[2])", 9),
            // The type of the result is made from `E`, and not from `E.B`.
            (
                "fn op<T>(x: T) -> Option<T> { Some(x) }",
                "match op(E.B) { Some(e) => n(e), None => 0 }",
                9,
            ),
            (
                "struct Box<T> { v: T }
                 fn bx<T>(x: T) -> Box<T> { new Box<T> { v: x } }
                 fn un(b: Box<E>) -> u64 { n(b.v) }",
                "un(bx(E.B))",
                9,
            ),
            (
                "fn ap<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }",
                "let (a, b) = ap(3, |x| (x, E.B)); a * 10 + n(b)",
                39,
            ),
            (
                "fn ap<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }",
                "let (e, k) = ap(5, |x| (E.B, x)); n(e) + k",
                14,
            ),
            (
                "fn id<T>(x: T) -> T { x }",
                "let t = (E.B, 5); let (e, k) = id(t); n(e) + k",
                14,
            ),
        ],
    );
    refused(
        "module m\nfn g() -> (u64, str) { (1, 2) }\nfn main() -> u64 { 0 }",
        "TYPE_MISMATCH",
    );
}

/// `Pay<Paid>` stays that in a tuple, a field, an `Option` and a generic struct, and when a
/// function gives the same value back.
#[test]
fn an_enum_with_a_known_variant_keeps_it_in_another_value() {
    let items = "enum Pay { Pending { id: u64 }, Paid { id: u64, at: u64 } }
        struct Order { p: Pay<Pending>, n: u64 }
        struct Box<T> { v: T }
        fn pay(p: Pay<Pending>) -> Pay<Paid> { new Pay.Paid { id: p.id, at: 9 } }
        fn at(p: Pay<Paid>) -> u64 { p.at * 10 + p.id }
        fn id<T>(x: T) -> T { x }
        fn five(p: Pay<Pending>) -> (Pay<Pending>, u64) { (p, 5) }";
    // Each time `at` gives 9 * 10 + 3.
    let source = format!(
        "module m\n{items}
         fn main() -> u64 {{
             let (q, n) = five(new Pay.Pending {{ id: 3 }});
             let mut r = at(pay(q)) + n;
             let o = new Order {{ p: new Pay.Pending {{ id: 3 }}, n: 4 }};
             r = r * 100 + at(pay(o.p)) + o.n;
             let s: Option<Pay<Paid>> = Some(pay(new Pay.Pending {{ id: 3 }}));
             r = r * 100 + match s {{ Some(paid) => at(paid), None => 0 }};
             let b = new Box<Pay<Paid>> {{ v: pay(new Pay.Pending {{ id: 3 }}) }};
             r = r * 100 + at(b.v);
             r * 100 + at(id(pay(new Pay.Pending {{ id: 3 }})))
         }}"
    );
    // The JIT and `--fast` have only variants with one field.
    runs(&source, &[&["run"], LLVM], "9897939393");
    wasm_gives(&source, 9897939393);
    // The variable has the type `Pay`, and `Pending` is not `Paid`.
    for wrong in [
        "fn main() -> u64 {
             let t = (new Pay.Pending { id: 3 }, 5); let (q, n) = t; at(pay(q)) + n
         }",
        "fn f(p: Pay<Pending>) -> (Pay<Paid>, u64) { (p, 5) }
         fn main() -> u64 { let (q, n) = f(new Pay.Pending { id: 3 }); at(q) + n }",
    ] {
        refused(&format!("module m\n{items}\n{wrong}"), "TYPE_MISMATCH");
    }
}

#[test]
fn a_method_on_a_closure_parameter_asks_for_its_type() {
    for (method, body) in [
        ("len", "let f = |x| x.len(); f(\"abc\")"),
        ("len", "let f = |x, y| x.len() + y; f([1], 2)"),
        ("trim_ascii", "let f = |x| x.trim_ascii().len(); f(\"abc\")"),
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        let out = refused(&source, "CANNOT_INFER_TYPE");
        let words = format!("write the parameter type: `.{method}` needs it");
        assert!(out.contains(&words), "{out}");
        assert_eq!(out.matches('✗').count(), 1, "{out}");
    }
    all_give(&[("str", "of_text(|x| x.trim_ascii())", "\"7\"")]);
}
