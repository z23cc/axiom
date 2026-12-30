//! A name means a variable, an item of its own module, an item of a module that it imports, or
//! something built in. No other module of the program changes that.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{agree_in, runs_in, ALL};
use support::workspace;

/// The code and the line of each error of the program, in the order of the lines.
fn errors(main: &str, files: &[(&str, &str)]) -> Vec<(String, String, u64)> {
    let (out, _) = workspace(main, files, &["check", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let all = report["tier0_diagnostics"].as_array().unwrap().iter();
    let text = |e: &serde_json::Value, key| e[key].as_str().unwrap_or_default().to_owned();
    let mut all: Vec<_> = all
        .map(|e| {
            (
                text(e, "code"),
                text(e, "file"),
                e["line"].as_u64().unwrap(),
            )
        })
        .collect();
    all.sort_by_key(|(_, _, line)| *line);
    all.dedup();
    all
}

#[test]
fn a_module_does_not_use_the_items_of_its_importer() {
    let lib = "module lib
        import dep;
        fn own(x: u64) -> u64 { x + 10 }
        fn f(x: u64) -> u64 { x + 7 }
        fn apply(f: fn(u64) -> u64, x: u64) -> u64 { f(x) }
        pub fn value(x: u64) -> u64 { apply(own, x) }
        pub fn imported(x: u64) -> u64 { helper(x) }
        pub fn param() -> u64 { apply(|y| y * 50, 30) }";
    let dep = "module dep\npub fn helper(x: u64) -> u64 { x + 1 }";
    let main = "module main
        import lib;
        fn helper(x: u64) -> u64 { 7000 }
        fn own(x: u64) -> u64 { 8000 }
        fn f(x: u64) -> u64 { 9000 }
        fn main() -> u64 { lib::value(0) + lib::imported(1) + lib::param() }";
    agree_in(main, &[("lib.ax", lib), ("dep.ax", dep)], 1512);

    let lib = "module lib
        pub fn a(x: u64) -> u64 { secretly(x) }
        pub fn b(x: u64) -> u64 { main() }
        pub fn c(x: Foo) -> u64 { x.v }";
    let main = "module main
        import lib;
        struct Foo { v: u64 }
        fn secretly(x: u64) -> u64 { 99 }
        fn main() -> u64 { lib::a(1) }";
    let found = errors(main, &[("lib.ax", lib)]);
    for (code, line) in [
        ("UNKNOWN_FUNCTION", 2),
        ("UNKNOWN_FUNCTION", 3),
        ("UNKNOWN_FIELD", 4),
    ] {
        let error = (code.into(), "lib.ax".into(), line);
        assert!(found.contains(&error), "{error:?}: {found:?}");
    }
}

#[test]
fn two_modules_can_have_types_of_the_same_name() {
    let lib = "module lib
        pub struct R { v: u64 }
        pub struct Bad { c: u64 }
        pub enum S { A, B { r: R } }
        pub trait Show { fn show(self) -> u64; }
        impl Show for R { fn show(self) -> u64 { self.v } }
        impl R { fn new(v: u64) -> R { R { v: v } } fn twice(self) -> u64 { self.v * 2 } }
        pub struct Box<T> { r: T }
        impl<T> Box<T> { fn get(self) -> T { self.r } }
        pub effect Log { fn note(x: u64) -> u64; }
        pub fn work(x: u64) -> u64 uses { Log } { Log.note(x) + 1 }
        pub fn quiet(x: u64) -> u64 { handle work(x) with Log { note(x) => x * 5 } }
        pub fn shown<T: Show>(x: T) -> u64 { x.show() }
        pub fn pick(s: S) -> u64 { match s { S.A => 1, S.B(b) => b.r.v } }
        pub fn apply(f: fn(R) -> R, r: R) -> R { f(r) }
        pub fn all() -> Vec<R> { [R { v: 1 }, R { v: 2 }] }
        pub fn some(x: u64) -> Option<R> { if x > 0 { Some(R { v: x }) } else { None } }
        pub fn result(x: u64) -> Result<R, Bad> { if x > 0 { Ok(R { v: x }) } else { Err(Bad { c: 9 }) } }
";
    let main = "module main
        import lib as l;
        struct R { w: bool }
        struct Bad { w: bool }
        enum S { X, Y }
        struct Box { q: u64 }
        trait Show { fn show(self) -> u64; }
        effect Log { fn note(x: u64) -> u64; }
        struct Z { v: u64 }
        impl l::Show for Z { fn show(self) -> u64 { self.v + 40 } }
        impl Show for R { fn show(self) -> u64 { if self.w { 4 } else { 5 } } }
        impl R { fn twice(self) -> u64 { if self.w { 6 } else { 7 } } }
        fn shown<T: l::Show>(x: T) -> u64 { x.show() }
        fn mine<T: Show>(x: T) -> u64 { x.show() }
        fn note() -> u64 uses { Log } { Log.note(2) }
        fn up(r: l::R) -> l::R { l::R { v: r.v * 10 } }
        fn value(r: Result<l::R, l::Bad>) -> u64 { match r { Ok(r) => r.v, Err(e) => e.c } }
        fn long(r: Result<l::R, l::Bad>) -> u64 {
            match r { Result<l::R, l::Bad>.Ok(r) => r.value.v, Result<l::R, l::Bad>.Err(e) => 1000 }
        }
        fn main() -> u64 {
            let b = l::Box<l::R> { r: l::R.new(21) };
            let q = Box { q: 5 };
            let r = R { w: true };
            if b.get().twice() * 100 + q.q * 10 + r.twice() != 4256 { return 1; }
            if l::pick(l::S.A) * 10 + l::pick(l::S.B { r: l::R { v: 9 } }) != 19 { return 2; }
            let s = S.Y;
            if (match s { S.X => 1, S.Y => 2 }) != 2 { return 3; }
            if shown(Z { v: 1 }) * 100 + l::shown(l::R { v: 3 }) * 10 + mine(r) != 4134 { return 4; }
            let theirs = handle l::work(5) with l::Log { note(x) => x * 3 };
            let ours = handle note() with Log { note(x) => x };
            if theirs * 100 + ours * 10 + l::quiet(1) != 1626 { return 5; }
            let v: Vec<l::R> = l::all();
            let r = v.get(1);
            if v.len() * 10 + r.v != 22 { return 6; }
            let r = l::apply(up, l::R { v: 2 });
            if r.v != 20 { return 7; }
            let o = match l::some(8) { Some(r) => r.v, None => 0 };
            if o * 100 + value(l::result(0)) * 10 + long(l::result(6)) != 896 { return 8; }
            42
        }";
    agree_in(main, &[("lib.ax", lib)], 42);

    let lib = "module lib
        pub type Small = u64 where self < 10;
        pub fn small(x: Small) -> u64 { x }";
    let main = "module main
        import lib;
        type Small = u64 where self < 100;
        fn small(x: Small) -> u64 { x }
        fn main() -> u64 { small(11) + lib::small(2) }";
    agree_in(main, &[("lib.ax", lib)], 13);
    let wrong = main.replace("lib::small(2)", "lib::small(12)");
    let (out, _) = workspace(&wrong, &[("lib.ax", lib)], &["check"], 2);
    assert!(out.contains("refinement_violated(lib__Small)"), "{out}");
}

#[test]
fn a_type_parameter_or_a_state_is_no_item() {
    let lib = "module lib
        pub struct T { a: u64 }
        pub struct Open { q: bool }
        pub struct U<T> { t: T }
        impl<T> U<T> { fn get(self) -> T { self.t } }
        pub fn id<T>(x: T) -> T { let y: T = x; y }
        pub fn first<T>(v: Vec<T>) -> T { v.get(0) }
        pub fn go() -> u64 { let t = T { a: 5 }; id(t.a) }
        pub typestate Door { Open { n: u64 }, Closed { n: u64 } }
        pub fn mk() -> Door<Open> { Door.Open { n: 10 } }
        pub fn close(d: Door<Open>) -> Door<Closed> { Door.Closed { n: d.n + 1 } }
        pub fn read(d: Door<Closed>) -> u64 { d.n }";
    let main = "module main
        import lib;
        struct T { b: bool }
        struct Closed { z: u64 }
        typestate Door { Shut { k: u64 } }
        fn hold(d: lib::Door<Open>) -> lib::Door<Closed> { lib::close(d) }
        fn main() -> u64 {
            let t = T { b: true };
            let u = lib::U<u64> { t: 4 };
            let n = lib::id(7) + lib::go() + u.get() + lib::first([8]);
            let door = hold(lib::mk());
            if t.b { n * 100 + lib::read(door) } else { 0 }
        }";
    agree_in(main, &[("lib.ax", lib)], 2411);
}

#[test]
fn two_modules_can_have_tables_of_the_same_name() {
    let lib = "module lib
        pub table T { v: u64, w: u64 }
        table Own { v: u64 }
        pub fn add(v: u64, w: u64) -> Key<T> uses { T } { T.insert(v, w) }
        pub fn v() -> u64 uses { T } { T.sum(v) }
        pub fn own() -> u64 uses { Own } { let k = Own.insert(5); Own[k].v }
        fn w() -> u64 { 1000 }
        pub fn text() -> str { f\"{w()}\" }";
    // The names of the columns are also those of functions.
    let main = "module main
        import lib;
        table T { v: u64 }
        table Own { q: bool }
        struct Held { k: Key<lib::T> }
        fn w() -> u64 { 1 }
        fn read(k: Key<lib::T>) -> u64 uses { lib::T } { lib::T[k].w }
        fn main() -> u64 uses { T, lib::T, lib::Own } {
            let held = Held { k: lib::add(5, 6) };
            let k = held.k;
            let j = T.insert(70);
            lib::T[k].w = 9;
            T[j].v += w();
            if read(k) * 1000 + T.sum(v) * 10 + v() != 9715 { return 1; }
            if lib::T.sum(w) * 10 + lib::own() != 95 { return 2; }
            if Str.len(f\"{lib::text()}{w()}\") != 5 { return 3; }
            42
        }";
    // Wasm has no tables and no number in a text.
    runs_in(main, &[("lib.ax", lib)], ALL, "42");
}

#[test]
fn a_variable_hides_an_item() {
    let lib = "module lib
        pub fn total(x: u64) -> u64 { x + 100 }
        pub fn twice(x: u64) -> u64 { x * 2 }
        pub fn n(x: u64) -> u64 { 1000 }
        priv fn hidden(x: u64) -> u64 { 1000 }
        pub fn a(v: Vec<u64>) -> u64 { let total = v.sum(); total(total) }
        pub fn b(total: fn(u64) -> u64) -> u64 { total(1) }
        pub fn c(x: u64) -> u64 { let n = |y| y * 2; n(x) + x }
        pub fn d(v: Vec<u64>) -> u64 { let mut n = 0; for (i, helper) in v.enumerate() { n = n + helper * i; } n }
        pub fn e(x: u64) -> u64 { match x { 0 => 7, helper => helper + 1 } }
        pub fn g(twice: u64) -> u64 { let mut total = 0; for twice in 0..3 { total += twice; } total * 10 + twice }
        pub fn h(o: Option<u64>) -> u64 { match o { Some(n) => n, None => 0 } }
        pub fn i() -> u64 { let f = |total| total + 1; f(4) }
        pub fn j(n: u64) -> u64 { let k = n; if k > 0 { let n = 5; } k + n }
        pub fn k(N: u64) -> u64 { let mut total = 0; par_for i in 0..(N) reduce(+: total) { total = total + i; } total }
        pub fn low(low: u64, r: u64) -> u64 requires { low > 1 && low < 9 } ensures |r| { r == low + 4 } { low + 4 }
        pub fn m(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x } {
            let mut g = x;
            let mut e = 0;
            while g > 0 invariant { e + g == x } decreases { g } { g = g - 1; e = e + 1; }
            e
        }";
    let main = "module main
        import lib;
        fn n(x: u64) -> u64 { 2000 }
        fn helper(x: u64) -> u64 { 3000 }
        fn y(x: u64) -> u64 { 4000 }
        fn i(x: u64) -> u64 { 5000 }
        fn v() -> u64 { 6000 }
        fn call(hidden: fn(u64) -> u64) -> u64 { hidden(1) }
        fn main() -> u64 {
            if lib::a([1, 2]) != 103 { return 1; }
            if b(|z| z + 4) != 5 { return 2; }
            if c(4) != 12 { return 3; }
            if d([3, 4, 5]) != 14 { return 4; }
            if e(6) * 10 + e(0) != 77 { return 5; }
            if g(9) != 39 { return 6; }
            if h(Some(3)) != 3 { return 7; }
            if lib::i() != 5 { return 8; }
            if j(3) != 6 { return 9; }
            if k(10) != 45 { return 10; }
            if low(2, 5) * 10 + m(3) != 63 { return 11; }
            if n(1) != 2000 { return 12; }
            let total = total(5);
            if total != 105 || total(1) != 101 { return 13; }
            let twice = |x| x * 3;
            if twice(2) != 6 { return 14; }
            if call(|x| x + 1) != 2 { return 15; }
            42
        }";
    agree_in(main, &[("lib.ax", lib)], 42);
}

#[test]
fn an_import_gives_the_items_of_that_module_only() {
    // Both `a` and `b` import `c`, and `b` and `main` import each other.
    let files = [
        (
            "a.ax",
            "module a
             import c;
             pub fn f() -> u64 { c::f() * 6 }
             pub fn mk() -> P { c::p().up() }
             pub fn a() -> u64 { a::f() }",
        ),
        (
            "b.ax",
            "module b
             import c as q;
             import main;
             pub fn f() -> u64 { 2 }
             pub fn read(p: q::P) -> u64 { p.v + c::f() }
             pub fn down(x: u64) -> u64 { if x == 0 { main::base() } else { base() + main::down(x - 1) } }
             priv fn mk() -> u64 { 1000 }",
        ),
        (
            "c.ax",
            "module c
             pub struct P { v: u64 }
             impl P { fn up(self) -> P { P { v: self.v + 1 } } }
             pub fn p() -> P { P { v: 3 } }
             pub fn f() -> u64 { 5 }",
        ),
    ];
    let main = "module main
        import a;
        import b as l;
        pub fn base() -> u64 { 7 }
        pub fn down(x: u64) -> u64 { l::down(x) + 1 }
        fn b() -> u64 { 3 }
        fn l() -> u64 { 4 }
        fn main() -> u64 {
            if a::f() * 10 + l::f() != 302 { return 1; }
            if l::read(mk()) != 9 { return 2; }
            if down(2) != 24 { return 3; }
            if b::f() * 100 + b() * 10 + l() != 234 { return 4; }
            if a() != 30 { return 5; }
            42
        }";
    agree_in(main, &files, 42);
}

#[test]
fn an_item_can_have_the_name_that_joining_gives_to_another_one() {
    let files = [
        (
            "Lib.ax",
            "module Lib
             pub struct P { v: u64 }
             pub fn f(x: u64) -> u64 { x + 1 }
             pub fn g() -> P { P { v: 7 } }",
        ),
        ("Lib__P.ax", "module Lib__P\npub fn g() -> u64 { 60 }"),
    ];
    let main = "module main
        import Lib;
        import Lib__P;
        struct Lib__P { w: u64 }
        fn Lib__f(x: u64) -> u64 { 500 }
        fn Lib__g() -> u64 { 700 }
        fn main() -> u64 {
            if Lib::f(1) + Lib__f(1) != 502 { return 1; }
            let Lib__f = |x| x * 1000;
            if Lib__f(3) + Lib::f(5) != 3006 { return 2; }
            let p = Lib__P { w: 8 };
            let Lib__g = Lib__g();
            let q = Lib::g();
            if q.v + p.w * 1000 + Lib__P::g() + Lib__g != 8767 { return 3; }
            42
        }";
    agree_in(main, &files, 42);
}

#[test]
fn a_method_and_a_function_cannot_have_one_name_in_the_compiled_program() {
    let lib = "module lib
pub struct A { v: u64 }
impl A { fn get(self) -> u64 { self.v } }
pub fn read(a: A) -> u64 { a.get() }";
    let main = "module main
        import lib;
        fn lib__A__get() -> u64 { 4 }
        fn main() -> u64 { let a = lib::A { v: 3 }; let n = a.get() * 10 + lib__A__get(); n + lib::read(a) * 100 }";
    agree_in(main, &[("lib.ax", lib)], 334);

    let method = "function 'A__get' has the name of the method 'get'";
    let of_lib = "function 'lib__A__get' has the name of the method 'get'";
    for (main, files, line, message) in [
        (
            "module main\nstruct A { v: u64 }\nimpl A { fn get(self) -> u64 { self.v } }\nfn A__get() -> u64 { 4 }\nfn main() -> u64 { 1 }",
            &[][..],
            4,
            method,
        ),
        (
            "module main\nstruct A<T> { v: T }\nfn A__get() -> u64 { 4 }\nimpl<T> A<T> { fn get(self) -> u64 { 1 } }\nfn main() -> u64 { 1 }",
            &[],
            3,
            method,
        ),
        (
            "module main\nimport lib;\nimport lib__A;\nfn main() -> u64 { 1 }",
            &[("lib.ax", lib), ("lib__A.ax", "module lib__A\n\npub fn get() -> u64 { 4 }")],
            3,
            of_lib,
        ),
        (
            "module main\nimport a;\nimport a__b;\nfn main() -> u64 { a::b__c() + a__b::c() }",
            &[
                ("a.ax", "module a\npub fn b__c() -> u64 { 30 }"),
                ("a__b.ax", "module a__b\n\npub fn c() -> u64 { 4 }"),
            ],
            3,
            "function 'a__b__c' has the name of the function on line 2",
        ),
    ] {
        let found = errors(main, files);
        let codes: Vec<_> = found.iter().map(|(code, _, line)| (&code[..], *line)).collect();
        assert_eq!(codes, [("DUPLICATE_DEFINITION", line)], "{main}");
        let (out, _) = workspace(main, files, &["check"], 2);
        assert!(out.contains(message), "{main}\n{out}");
    }
}

#[test]
fn a_program_can_define_a_name_of_the_library() {
    let lib = "module lib
        import std_bytes;
        pub fn bytes(s: str) -> u64 { let b = Bytes.from_str(s); b.len() }
        pub fn some(x: u64) -> Option<u64> { if x > 3 { Some(x) } else { None } }
        pub fn next(x: u64) -> Result<u64, str> { let v = checked(x)?; Ok(v + 1) }
        fn checked(x: u64) -> Result<u64, str> { if x > 3 { Ok(x) } else { Err(\"no\") } }
        pub fn json() -> u64 { let o = JsonObj.new(); o.len() }
        pub fn min(a: u64) -> u64 { 80 }";
    let main = "module main
        import lib;
        import std_math;
        import std_codec;
        struct Bytes { n: u64 }
        struct JsonObj { v: u64 }
        impl JsonObj { fn new() -> JsonObj { JsonObj { v: 41 } } }
        enum Option { No, Yes }
        enum Result { Lost, Won { n: u64 } }
        fn abs(x: i64) -> i64 { 1000 }
        fn max(a: i64, b: i64) -> i64 { 90 }
        fn won(r: Result) -> u64 { match r { Result.Lost => 1, Result.Won(w) => w.n } }
        fn main() -> u64 {
            let b = Bytes { n: 2 };
            if b.n * 10 + lib::bytes(\"abc\") != 23 { return 1; }
            let o = Option.Yes;
            let k = match o { Option.No => 1, Option.Yes => 2 };
            let m = match lib::some(9) { Some(v) => v, None => 0 };
            if k * 10 + m != 29 { return 2; }
            let n = match lib::next(9) { Ok(v) => v, Err(e) => 100 };
            if n * 100 + won(Result.Won { n: 7 }) * 10 + won(Result.Lost) != 1071 { return 3; }
            let j = JsonObj.new();
            if j.v * 10 + lib::json() != 410 { return 4; }
            if abs(3) + max(3, 9) + std_math::max(3, 9) != 1099 { return 5; }
            if lib::min(1) != 80 { return 6; }
            42
        }";
    agree_in(main, &[("lib.ax", lib)], 42);
}

#[test]
fn an_extern_function_keeps_its_c_symbol() {
    let module = |name: &str, factor: u64| {
        format!(
            "module {name}
             pub extern fn llabs(x: i64) -> i64 uses {{ Ffi }};
             pub fn f(x: i64) -> i64 uses {{ Ffi }} {{ sanitize(llabs(x)) * {factor} }}"
        )
    };
    let (a, b) = (module("a", 1), module("b", 10));
    let main = "module main
        import a;
        import b;
        fn llabs(x: i64) -> i64 { 300 }
        fn main() -> i64 uses { Ffi } { a::f(-4) + b::f(-7) + llabs(1) + sanitize(b::llabs(-1000)) }";
    // The interpreter and the JIT do not link this function.
    runs_in(
        main,
        &[("a.ax", &a), ("b.ax", &b)],
        &ALL[ALL.len() - 1..],
        "1374",
    );
    let main = "module main
        import std_ffi;
        fn free(x: u64) -> u64 { x + 1 }
        fn main() -> u64 uses { Ffi } { let b = alloc_buffer(41); free(b.size) }";
    runs_in(main, &[], ALL, "42");
    // The interpreter has this one, but not the JIT.
    let labs = [("a.ax", "module a\npub extern fn labs(x: i64) -> i64 uses { Ffi };\npub extern fn abs(x: i64) -> i64 uses { Ffi };")];
    let main = "module main
        import a;
        fn main() -> i64 uses { Ffi } { sanitize(a::labs(-3)) * 10 + sanitize(a::abs(-4)) }";
    runs_in(main, &labs, &[&["run"], ALL[ALL.len() - 1]], "34");
    // One symbol is one function.
    let main = "module main\nimport a;\nfn main() -> u64 { 1 }\nextern fn llabs(x: u64) -> i64;";
    let found = errors(main, &[("a.ax", &a)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((&found[0].0[..], found[0].2), ("FFI_ABI_MISMATCH", 4));
}

/// `$` stands for the names of a program that are its own, `@` for the prefix of the module.
const REFERENCES: &[&str] = &[
    "fn $() -> u64 { @f(1) }",
    "fn $a(h: fn(u64) -> u64) -> u64 { h(1) } fn $() -> u64 { $a(@f) }",
    "fn $(r: @R) -> u64 { 1 }",
    "fn $(r: Vec<@R>) -> u64 { 1 }",
    "fn $(r: fn(@R) -> u64) -> u64 { 1 }",
    "fn $(r: fn(u64) -> @R) -> u64 { 1 }",
    "fn $() -> @R { $() }",
    "fn $() -> u64 { let r: Vec<@R> = []; 1 }",
    "struct $ { r: @R }",
    "enum $ { A { r: @R } }",
    "fn $() -> u64 { let r = @R { v: 1 }; 1 }",
    "fn $() -> u64 { @R.new() }",
    "fn $() -> u64 { let s = @S.B { v: 1 }; 1 }",
    "fn $(x: u64) -> u64 { match x { @S.A => 1, _ => 2 } }",
    "fn $() -> u64 { let k = @T.insert(1); 1 }",
    "fn $(k: u64) -> u64 { @T[k].v }",
    "fn $(k: u64) -> u64 { @T[k].v = 1; 1 }",
    "fn $(k: Key<@T>) -> u64 { 1 }",
    "fn $() -> u64 { @Log.note(1) }",
    "fn $() -> u64 { handle 1 with @Log { note(x) => 1 } }",
    "fn $<Q: @Show>(x: Q) -> u64 { 1 }",
    "struct $ { v: u64 } impl @Show for $ { fn show(self) -> u64 { 1 } }",
    "impl @R { fn $(self) -> u64 { 1 } }",
    "type $ = @Small where self > 1;",
    "type $ = u64 where @f(self) > 1;",
    "fn $(x: u64) -> u64 requires { @f(x) > 1 } { 1 }",
    "fn $(x: u64) -> u64 ensures |r| { @f(r) > 1 } { 1 }",
    "fn $(x: u64) -> u64 decreases { @f(x) } { 1 }",
    "fn $(x: u64) -> u64 { while x > 1 invariant { @f(x) > 1 } { } 1 }",
    "fn $() -> u64 { let c = |x| @f(x); 1 }",
    "fn $() -> i64 uses { Ffi } { sanitize(@getpid()) }",
    "test \"$\" { assert(@f(1) == 1); }",
    "extern fn $(r: @R) -> u64;",
    "effect $ { fn n(r: @R) -> u64; }",
    "trait $ { fn n(self, r: @R) -> u64; }",
];

const USES: &[&str] = &[
    "fn $() -> u64 uses { @T } { 1 }",
    "fn $() -> u64 uses { @Log } { 1 }",
    "extern fn $() -> u64 uses { @Log };",
];

/// The items that `REFERENCES` names, with `vis` before each.
fn library(name: &str, vis: &str) -> String {
    let items = [
        "fn f(x: u64) -> u64 { x }",
        "struct R { v: u64 }",
        "enum S { A, B { v: u64 } }",
        "table T { v: u64 }",
        "effect Log { fn note(x: u64) -> u64; }",
        "trait Show { fn show(self) -> u64; }",
        "type Small = u64 where self < 10;",
        "extern fn getpid() -> i64 uses { Ffi };",
    ];
    let items = items.map(|item| format!("{vis}{item}\n"));
    format!(
        "module {name}\npub fn open() -> u64 {{ 1 }}\n{}",
        items.concat()
    )
}

#[test]
fn each_kind_of_reference_to_an_item_that_it_cannot_mean_is_an_error() {
    let public = library("lib", "pub ");
    let private = library("lib", "priv ");
    let unmarked = library("lib", "");
    let empty = "module lib\npub fn open() -> u64 { 1 }";
    let two = library("two", "pub ");
    let between = "module between\nimport lib;\npub fn open() -> u64 { 1 }";
    let mut wrong = Vec::new();
    for (code, imports, prefix, lib, uses) in [
        ("PRIVATE_SYMBOL_ACCESS", "lib", "", &private[..], &[][..]),
        ("PRIVATE_SYMBOL_ACCESS", "lib", "lib::", &private, &[]),
        ("PRIVATE_SYMBOL_ACCESS", "lib", "lib::", &unmarked, &[]),
        ("AMBIGUOUS_NAME", "lib; import two", "", &public, USES),
        ("UNKNOWN_MODULE", "between", "lib::", &public, USES),
        ("UNKNOWN_SYMBOL", "lib", "lib::", empty, USES),
    ] {
        let mut main = format!("module main import {imports}; fn main() -> u64 {{ 1 }}");
        for (i, item) in REFERENCES.iter().chain(uses).enumerate() {
            main += &format!(
                "\n{}",
                item.replace('$', &format!("q{i}")).replace('@', prefix)
            );
        }
        let files = [("lib.ax", lib), ("two.ax", &two), ("between.ax", between)];
        let found = errors(&main, &files);
        let found: Vec<u64> = (found.iter())
            .filter(|(c, ..)| c == code)
            .map(|(_, _, line)| *line)
            .collect();
        for (i, text) in main.lines().enumerate().skip(1) {
            if !found.contains(&(i as u64 + 1)) {
                wrong.push((code, text.to_owned()));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_reference_that_is_clear_is_no_error() {
    let lib = library("lib", "pub ");
    let private = library("two", "priv ");
    let mut main = "module main\nimport lib;\nimport two;\nfn main() -> u64 { f(41) + open(1) }
        fn open(x: u64) -> u64 { x }"
        .to_owned();
    for (i, item) in USES.iter().enumerate() {
        main += &format!(
            "\n{}",
            item.replace('$', &format!("p{i}")).replace('@', "two::")
        );
        main += &format!("\n{}", item.replace('$', &format!("q{i}")).replace('@', ""));
    }
    let files = [("lib.ax", &lib[..]), ("two.ax", &private)];
    runs_in(&main, &files, ALL, "42");
}
