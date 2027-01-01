//! A name means a variable, an item of its own module, an item of a module that it imports, or
//! something built in. No other module of the program changes that.
use crate::engines;
use crate::support;
use engines::{ALL, agree_in, runs_in};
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

    let peek = "module peek
        pub fn look() -> u64 uses { data } { data.len() }
        pub fn wipe() uses { data } { data.clear(); }";
    let main = "module main
        import peek;
        durable table data { n: u64 }
        fn main() -> u64 uses { data } { let k = data.insert(5); peek::wipe(); data.len() }";
    let found = errors(main, &[("peek.ax", peek)]);
    for line in [2, 3] {
        let error = ("UNKNOWN_RECEIVER".into(), "peek.ax".into(), line);
        assert!(found.contains(&error), "{error:?}: {found:?}");
    }
}

#[test]
fn two_modules_can_have_types_of_the_same_name() {
    let lib = "module lib
        pub struct R { pub v: u64 }
        pub struct Bad { pub c: u64 }
        pub enum S { A, B { r: R } }
        pub trait Show { fn show(self) -> u64; }
        impl Show for R { fn show(self) -> u64 { self.v } }
        impl R { pub fn new(v: u64) -> R { new R { v } } pub fn twice(self) -> u64 { self.v * 2 } }
        pub struct Box<T> { pub r: T }
        impl<T> Box<T> { pub fn get(self) -> T { self.r } }
        pub effect Log { fn note(x: u64) -> u64; }
        pub fn work(x: u64) -> u64 uses { Log } { Log.note(x) + 1 }
        pub fn quiet(x: u64) -> u64 { handle work(x) with Log { note(x) => x * 5 } }
        pub fn shown<T: Show>(x: T) -> u64 { x.show() }
        pub fn pick(s: S) -> u64 { match s { S.A => 1, S.B as b => b.r.v } }
        pub fn apply(f: fn(R) -> R, r: R) -> R { f(r) }
        pub fn all() -> Vec<R> { [new R { v: 1 }, new R { v: 2 }] }
        pub fn some(x: u64) -> Option<R> { if x > 0 { Some(new R { v: x }) } else { None } }
        pub fn result(x: u64) -> Result<R, Bad> { if x > 0 { Ok(new R { v: x }) } else { Err(new Bad { c: 9 }) } }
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
        fn up(r: l::R) -> l::R { new l::R { v: r.v * 10 } }
        fn value(r: Result<l::R, l::Bad>) -> u64 { match r { Ok(row) => row.v, Err(e) => e.c } }
        fn long(r: Result<l::R, l::Bad>) -> u64 {
            match r { Ok(ok) => ok.v, Err(e) => 1000 }
        }
        fn main() -> u64 {
            let b = new l::Box<l::R> { r: l::R.new(21) };
            let q = new Box { q: 5 };
            let r = new R { w: true };
            if b.get().twice() * 100 + q.q * 10 + r.twice() != 4256 { return 1; }
            if l::pick(l::S.A) * 10 + l::pick(new l::S.B { r: new l::R { v: 9 } }) != 19 { return 2; }
            let s = S.Y;
            if (match s { S.X => 1, S.Y => 2 }) != 2 { return 3; }
            if shown(new Z { v: 1 }) * 100 + l::shown(new l::R { v: 3 }) * 10 + mine(r) != 4134 { return 4; }
            let theirs = handle l::work(5) with l::Log { note(x) => x * 3 };
            let ours = handle note() with Log { note(x) => x };
            if theirs * 100 + ours * 10 + l::quiet(1) != 1626 { return 5; }
            let v: Vec<l::R> = l::all();
            let r = v[1];
            if v.len() * 10 + r.v != 22 { return 6; }
            let r = l::apply(up, new l::R { v: 2 });
            if r.v != 20 { return 7; }
            let o = match l::some(8) { Some(row) => row.v, None => 0 };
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
        pub struct U<T> { pub t: T }
        impl<T> U<T> { pub fn get(self) -> T { self.t } }
        pub fn id<T>(x: T) -> T { let y: T = x; y }
        pub fn first<T>(v: Vec<T>) -> T { v[0] }
        pub fn go() -> u64 { let t = new T { a: 5 }; id(t.a) }
        pub typestate Door { Open { n: u64 }, Closed { n: u64 } }
        pub fn mk() -> Door<Open> { new Door.Open { n: 10 } }
        pub fn close(d: Door<Open>) -> Door<Closed> { new Door.Closed { n: d.n + 1 } }
        pub fn read(d: Door<Closed>) -> u64 { d.n }";
    let main = "module main
        import lib;
        struct T { b: bool }
        struct Closed { z: u64 }
        typestate Door { Shut { k: u64 } }
        fn hold(d: lib::Door<Open>) -> lib::Door<Closed> { lib::close(d) }
        fn main() -> u64 {
            let t = new T { b: true };
            let u = new lib::U<u64> { t: 4 };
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
            let held = new Held { k: lib::add(5, 6) };
            let k = held.k;
            let j = T.insert(70);
            lib::T[k].w = 9;
            T[j].v += w();
            if read(k) * 1000 + T.sum(v) * 10 + v() != 9715 { return 1; }
            if lib::T.sum(w) * 10 + lib::own() != 95 { return 2; }
            if f\"{lib::text()}{w()}\".len() != 5 { return 3; }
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
        fn hidden(x: u64) -> u64 { 1000 }
        pub fn a(v: Vec<u64>) -> u64 { let total = v.wrapping_sum(); lib::total(total) }
        pub fn b(total: fn(u64) -> u64) -> u64 { total(1) }
        pub fn c(x: u64) -> u64 { let n = |y| y * 2; n(x) + x }
        pub fn d(v: Vec<u64>) -> u64 { let mut n = 0; for (i, helper) in v.enumerate() { n += helper * i; } n }
        pub fn e(x: u64) -> u64 { match x { 0 => 7, let helper => helper + 1 } }
        pub fn g(twice: u64) -> u64 { let mut total = 0; for twice in 0..3 { total += twice; } total * 10 + twice }
        pub fn h(o: Option<u64>) -> u64 { match o { Some(n) => n, None => 0 } }
        pub fn i() -> u64 { let f = |total| total + 1; f(4) }
        pub fn j(n: u64) -> u64 { let k = n; if k > 0 { let n = 5; } k + n }
        pub fn k(N: u64) -> u64 uses { Task } { let mut total = 0; par_for i in 0..(N) reduce(+: total) { total += i; } total }
        pub fn low(low: u64, r: u64) -> u64 requires { low > 1 && low < 9 } ensures |result| { result == low + 4 } { low + 4 }
        pub fn m(x: u64) -> u64 requires { x < 9 } ensures |r| { r == x } {
            let mut g = x;
            let mut e = 0;
            while g > 0 invariant { e + g == x } decreases { g } { g -= 1; e += 1; }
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
        fn main() -> u64 uses { Task } {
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
            if total != 105 || lib::total(1) != 101 { return 13; }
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
             fn mk() -> u64 { 1000 }",
        ),
        (
            "c.ax",
            "module c
             pub struct P { pub v: u64 }
             impl P { pub fn up(self) -> P { new P { v: self.v + 1 } } }
             pub fn p() -> P { new P { v: 3 } }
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
             pub struct P { pub v: u64 }
             pub fn f(x: u64) -> u64 { x + 1 }
             pub fn g() -> P { new P { v: 7 } }",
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
            let p = new Lib__P { w: 8 };
            let Lib__g = Lib__g();
            let q = Lib::g();
            if q.v + p.w * 1000 + Lib__P::g() + Lib__g != 8767 { return 3; }
            42
        }";
    agree_in(main, &files, 42);
}

/// `Option<u64>` is not a type `Option__u64`, and two copies of a generic type are two types.
#[test]
fn a_copy_of_a_generic_type_has_a_name_that_no_program_can_write() {
    for (items, body, value) in [
        (
            "struct Option__u64 { a: u64 }",
            "let t = Some(10); let u = new Option__u64 { a: 20 };
             t.unwrap_or(1) + u.a",
            30,
        ),
        (
            "struct Vec_u8 { a: u64 }
             fn bytes() -> Option<Vec<u8>> { let mut b: Vec<u8> = []; b.push(7); Some(b) }
             fn own() -> Option<Vec_u8> { Some(new Vec_u8 { a: 30 }) }",
            "let x = match bytes() { Some(v) => v.len(), None => 0 };
             x * 100 + match own() { Some(v) => v.a, None => 0 }",
            130,
        ),
        (
            "struct Tuple2__u64__u64 { q: u64 }
             fn pair() -> (u64, u64) { (3, 4) }",
            "let t = new Tuple2__u64__u64 { q: 10 }; let (a, b) = pair(); a * 100 + b + t.q",
            314,
        ),
        // `P<X, Y__Z>` and `P<X__Y, Z>`
        (
            "struct X__Y { a: u64 }
             struct Y__Z { a: u64 }
             struct X { a: u64 }
             struct Z { a: u64 }
             struct P<A, B> { a: A, b: B }",
            "let p = new P<X, Y__Z> { a: new X { a: 1 }, b: new Y__Z { a: 20 } };
             let q = new P<X__Y, Z> { a: new X__Y { a: 300 }, b: new Z { a: 4000 } };
             p.a.a + p.b.a + q.a.a + q.b.a",
            4321,
        ),
        // The method of a trait for each type: 1 + 20, and the function with 5 + 1000.
        (
            "trait T { fn go(self) -> u64; }
             struct A { v: u64 }
             struct A__b { v: u64 }
             impl T for A { fn go(self) -> u64 { self.v } }
             impl T for A__b { fn go(self) -> u64 { self.v * 2 } }
             fn A__go(a: A) -> u64 { a.v + 1000 }
             fn call<X: T>(x: X) -> u64 { x.go() }",
            "call(new A { v: 1 }) + call(new A__b { v: 10 }) + A__go(new A { v: 5 })",
            1026,
        ),
        (
            "trait Show { fn show(self) -> u64; }
             struct Box<T> { v: T, k: u64 }
             struct Box__u64 { k: u64 }
             impl<T> Show for Box<T> { fn show(self) -> u64 { self.k } }
             impl Show for Box__u64 { fn show(self) -> u64 { self.k * 2 } }
             fn call<X: Show>(x: X) -> u64 { x.show() }",
            "let one = new Box<u64> { v: 1, k: 4 };
             let two = new Box<Box<u64>> { v: new Box<u64> { v: 1, k: 2 }, k: 5 };
             call(one) * 100 + call(two) * 10 + call(new Box__u64 { k: 3 })",
            456,
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
        agree_in(&source, &[], value);
    }
}

/// `Box<Option<u64>>` is in a message as a program writes it, and not with the name of its copy.
#[test]
fn a_message_shows_a_generic_type_as_a_program_writes_it() {
    let items = "struct Box<T> { v: T }
        struct P<A, B> { a: A, b: B }
        fn id<T>(x: T) -> T { x }";
    for (wrong, exit, message) in [
        (
            "fn f(b: Box<Option<u64>>) -> u64 { 1 }
             fn g() -> u64 { f(new Box<Option<str>> { v: Some(\"a\") }) }",
            2,
            "argument for 'b' expects Box<Option<u64>>, found Box<Option<str>>",
        ),
        (
            "fn f(b: P<Vec<u8>, Map<str, u64>>) -> u64 { b }",
            2,
            "body evaluates to P<Vec<u8>,Map<str,u64>>",
        ),
        (
            "fn f() -> u64 { let t = id((1.5, 2)); t }",
            2,
            "body evaluates to Tuple2<f64,u64>",
        ),
        (
            "fn f(b: Box<Box<Option<u64>>>, c: Box<u64>) -> u64 { b }",
            2,
            "body evaluates to Box<Box<Option<u64>>>",
        ),
        // The type of a hole, which is no error
        (
            "fn f(b: Box<u64>) -> u64 { let x: Box<Option<u64>> = ?; 1 }",
            0,
            "expects `Box<Option<u64>>`",
        ),
    ] {
        let source = format!("module m\n{items}\n{wrong}\nfn main() -> u64 {{ 1 }}");
        let (out, err) = workspace(&source, &[], &["check"], exit);
        assert!(out.contains(message), "{source}\n{out}{err}");
        assert!(!format!("{out}{err}").contains('$'), "{source}\n{out}{err}");
    }
}

#[test]
fn each_item_and_each_method_has_a_name_of_its_own_in_the_compiled_program() {
    let lib = "module lib
        pub struct A { pub v: u64 }
        impl A { pub fn get(self) -> u64 { self.v } }
        pub fn read(a: A) -> u64 { a.get() }";
    let get = "pub fn get(x: u64) -> u64 { x + 999 }";
    let (s, box_u64) = (
        format!("module S\n{get}"),
        format!("module Box__u64\n{get}"),
    );
    let generic = "struct Box<T> { s: str, v: T }
        impl<T> Box<T> { fn get(self) -> u64 { self.s.len() } }
        fn boxed() -> u64 { let b = new Box<u64> { s: \"hello\", v: 42 }; b.get() * 10000 }";
    let show = "module b
        import a;
        pub trait Show { fn show(self) -> u64; }
        impl Show for a::Foo { fn show(self) -> u64 { self.x + 10 } }
        pub fn call_show(f: a::Foo) -> u64 { f.show() }";
    for (main, files, value) in [
        (
            "import lib;
             fn lib__A__get() -> u64 { 4 }
             fn main() -> u64 { let a = new lib::A { v: 3 }; let n = a.get() * 10 + lib__A__get(); n + lib::read(a) * 100 }",
            &[("lib.ax", lib)][..],
            334,
        ),
        (
            "struct A { v: u64 }
             impl A { fn get(self) -> u64 { self.v } }
             fn A__get() -> u64 { 4 }
             fn main() -> u64 { let a = new A { v: 3 }; a.get() * 10 + A__get() }",
            &[],
            34,
        ),
        (
            "struct A { v: u64 }
             struct A__b { v: u64 }
             impl A { fn b__go(self) -> u64 { self.v } }
             impl A__b { fn go(self) -> u64 { self.v } }
             fn main() -> u64 { let a = new A { v: 10 }; let b = new A__b { v: 20 }; a.b__go() + b.go() * 10 }",
            &[],
            210,
        ),
        (
            "struct A<T> { v: T }
             fn A__get() -> u64 { 4 }
             impl<T> A<T> { fn get(self) -> T { self.v } }
             fn main() -> u64 { let a = new A<u64> { v: 3 }; a.get() * 10 + A__get() }",
            &[],
            34,
        ),
        (
            "import lib;
             import lib__A;
             fn main() -> u64 { let a = new lib::A { v: 3 }; a.get() * 10 + lib__A::get() }",
            &[("lib.ax", lib), ("lib__A.ax", "module lib__A\npub fn get() -> u64 { 4 }")],
            34,
        ),
        (
            "import a;
             import a__b;
             fn main() -> u64 { a::b__c() * 100 + a__b::c() }",
            &[
                ("a.ax", "module a\npub fn b__c() -> u64 { 10 }"),
                ("a__b.ax", "module a__b\npub fn c() -> u64 { 20 }"),
            ],
            1020,
        ),
        (
            "import S;
             struct S { s: str }
             impl S { fn get(self) -> u64 { self.s.len() } }
             fn main() -> u64 { let v = new S { s: \"hello\" }; v.get() * 10000 + S::get(1) }",
            &[("S.ax", &s)],
            51_000,
        ),
        // The compiler adds the type `Bytes` of the library, also without an import.
        (
            "import Bytes;
             fn main() -> u64 { let b = Bytes.from_str(\"hello\"); b.len() * 10000 + Bytes::len(1) }",
            &[("Bytes.ax", "module Bytes\npub fn len(x: u64) -> u64 { x + 999 }")],
            51_000,
        ),
        (
            "import Bytes;
             fn main() -> u64 { Bytes::from_str(1) }",
            &[("Bytes.ax", "module Bytes\npub fn from_str(x: u64) -> u64 { x + 999 }")],
            1000,
        ),
        (
            "import Vec;
             import Str;
             fn main() -> u64 {
                 let mut v = [1, 2];
                 v.push(3);
                 v.len() * 100000 + Vec::len(1) * 10 + Vec::push(1) + \"abc\".len() + Str::len(1)
             }",
            &[
                ("Str.ax", "module Str\npub fn len(x: u64) -> u64 { x + 999 }"),
                ("Vec.ax", "module Vec\npub fn len(x: u64) -> u64 { x + 999 }\npub fn push(x: u64) -> u64 { x + 1 }"),
            ],
            311_005,
        ),
        // The copies of a generic item get their names later.
        (
            &format!("{generic}\nfn Box__u64__get(x: u64) -> u64 {{ x + 999 }}\nfn main() -> u64 {{ boxed() + Box__u64__get(1) }}"),
            &[],
            51_000,
        ),
        (
            &format!("import Box__u64;\n{generic}\nfn main() -> u64 {{ boxed() + Box__u64::get(1) }}"),
            &[("Box__u64.ax", &box_u64)],
            51_000,
        ),
        (
            "import a;
             import b;
             fn a__Foo__show() -> u64 { 500 }
             fn main() -> u64 { b::call_show(new a::Foo { x: 3 }) * 1000 + a__Foo__show() }",
            &[("a.ax", "module a\npub struct Foo { pub x: u64 }"), ("b.ax", show)],
            13_500,
        ),
        // The variable `f` of the import takes the short name from the function.
        (
            "import lib;
             fn f() -> u64 { 10 }
             fn main__f() -> u64 { 20 }
             fn main() -> u64 { f() * 10000 + main__f() * 100 + lib::g() }",
            &[("lib.ax", "module lib\npub fn g() -> u64 { let f = 1; f }")],
            102_001,
        ),
    ] {
        agree_in(&format!("module main\n{main}"), files, value);
    }

    // Wasm has no tables.
    let table = |module: &str, name: &str, n: u64| {
        format!(
            "module {module}
             pub table {name} {{ n: u64 }}
             pub fn f() -> u64 uses {{ {name} }} {{ let k = {name}.insert({n}); {name}.sum(n) }}"
        )
    };
    let (a, b) = (table("a", "b__T", 10), table("a__b", "T", 20));
    let main = "module main
        import a;
        import a__b;
        fn main() -> u64 uses { a::b__T, a__b::T } { a::f() * 100 + a__b::f() }";
    runs_in(main, &[("a.ax", &a), ("a__b.ax", &b)], ALL, "1020");
}

#[test]
fn a_name_with_its_module_means_the_item_next_to_a_variable_of_the_name() {
    let lib = [("lib.ax", "module lib\npub fn foo(x: i64) -> i64 { x * 10 }")];
    let main = "module main
        import lib;
        fn apply(f: fn(i64) -> i64, x: i64) -> i64 { f(x) }
        fn twice(x: i64) -> i64 { x * 2 }
        fn imported() -> i64 { let first = foo(5); let foo = |x| x + 1; first * 10000 + apply(foo, 5) * 100 + lib::foo(5) }
        fn own() -> i64 { let twice = |x| x * 3; twice(2) * 100 + main::twice(2) }
        fn before() -> i64 { let foo = foo(5); foo + lib::foo(2) }
        fn twice__local(x: i64) -> i64 { x + 900 }
        fn with_item() -> i64 { let twice = |x| x + 1; twice(5) * 1000000 + main::twice(5) * 1000 + twice__local(5) }
        fn with_variable() -> i64 { let foo__local: i64 = 1000; let foo: i64 = 5; let y = lib::foo(2); foo__local + foo + y }
        fn main() -> i64 {
            if imported() != 500650 { return 1; }
            if own() != 604 { return 2; }
            if before() != 70 { return 3; }
            if with_item() != 6010905 { return 4; }
            if with_variable() != 1025 { return 5; }
            42
        }";
    agree_in(main, &lib, 42);

    let main = "module main
        import lib;
        fn compute(x: i64) -> i64 requires { x > 0 && x < 100 } ensures |foo| { foo == lib::foo(x) } { foo(x) }
        fn main() -> i64 { compute(5) }";
    agree_in(main, &lib, 50);
    let (out, _) = workspace(main, &lib, &["check"], 0);
    assert!(out.contains("Proven (SMT_T1)  compute#"), "{out}");
}

#[test]
fn an_import_with_as_gives_the_alias_only() {
    let files = [
        ("util.ax", "module util\npub fn f() -> u64 { 100 }"),
        ("bar/util.ax", "module bar_util\npub fn f() -> u64 { 200 }"),
    ];
    for imports in [
        "import util; import bar::util as u2;",
        "import bar::util as u2; import util;",
    ] {
        let main =
            format!("module main\n{imports}\nfn main() -> u64 {{ util::f() * 1000 + u2::f() }}");
        agree_in(&main, &files, 100_200);
    }
}

#[test]
fn a_private_item_of_an_import_does_not_hide_a_built_in_type() {
    let lib = "module lib
        struct Option { z: u64 }
        struct Tuple2 { z: u64 }
        type u8 = u64;
        pub fn helper() -> u64 { 1 }";
    let main = "module main
        import lib;
        fn f(b: u8) -> Option<u64> { Some(b + lib::helper()) }
        fn main() -> u64 { let t = (1, 2); match f(5) { Some(v) => v + t.1, None => 0 } }";
    agree_in(main, &[("lib.ax", lib)], 8);
}

#[test]
fn only_pub_is_public() {
    let lib = "module lib
pub struct S { pub a: u64, b: u64 }
impl S {
    pub fn make() -> S { new S { a: 1, b: 2 } }
    fn inner(self) -> u64 { self.b }
}
pub enum E { One { n: u64 } }
pub trait Show { fn show(self) -> u64; }
impl Show for S { fn show(self) -> u64 { self.inner() } }
pub fn one() -> E { new E.One { n: 1 } }
fn hidden() -> u64 { 1 }
";
    let main = |body: &str| format!("module main\nimport lib;\nfn main() -> u64 {{ {body} }}\n");
    let public = "let s = S.make(); let n = match one() { E.One as e => e.n }; s.a + s.show() + n";
    agree_in(&main(public), &[("lib.ax", lib)], 4);
    let plain = "module lib\nfn hidden() -> u64 { 1 }\n";
    for (lib, body, code) in [
        (lib, "S.make().b", "PRIVATE_FIELD_ACCESS"),
        (
            lib,
            "let s = new S { a: 1, b: 2 }; s.a",
            "PRIVATE_FIELD_ACCESS",
        ),
        (lib, "S.make().inner()", "PRIVATE_SYMBOL_ACCESS"),
        (lib, "lib::hidden()", "PRIVATE_SYMBOL_ACCESS"),
        (lib, "hidden()", "PRIVATE_SYMBOL_ACCESS"),
        // A module without any `pub`.
        (plain, "hidden()", "PRIVATE_SYMBOL_ACCESS"),
    ] {
        let found = errors(&main(body), &[("lib.ax", lib)]);
        assert!(found.iter().any(|(c, ..)| c == code), "{body}: {found:?}");
    }
}

#[test]
fn an_error_of_a_private_type_or_of_two_methods_says_where_and_what_it_is() {
    let lib = "module lib
struct Hidden { n: u64 }
trait Internal { fn twice(self) -> u64; }
pub struct Account { n: u64 }
impl Internal for Account { fn twice(self) -> u64 { self.n * 2 } }
pub fn open() -> Account { new Account { n: 1 } }
pub fn four(a: Account) -> u64 { a.twice() * 2 }";
    let files = [("lib.ax", lib)];
    // The result types, and not the functions.
    let main = "module main
import lib;
fn f(a: u64, g: fn(u64) -> u64) -> Hidden { f(a, g) }
fn g(a: u64)
    -> Option<lib::Hidden> { None }
struct S { n: u64 }
impl S { fn m(self) -> Hidden { self.m() } }
fn main() -> u64 { 1 }";
    let (out, _) = workspace(main, &files, &["check"], 2);
    for place in ["3:36", "5:20", "7:24"] {
        let error = format!("[PRIVATE_SYMBOL_ACCESS] {place}: Hidden");
        assert!(out.contains(&error), "{place}\n{out}");
    }

    let main = "module main
import lib;
trait Mine { fn twice(self) -> u64; }
impl Mine for Account { fn twice(self) -> u64 { 3 } }
fn main() -> u64 { open().twice() }";
    let (out, _) = workspace(main, &files, &["check"], 2);
    assert!(out.contains("[DUPLICATE_METHOD]"), "{out}");
    assert!(!out.contains("PRIVATE_SYMBOL_ACCESS"), "{out}");
}

#[test]
fn the_condition_of_an_imported_type_can_call_a_private_function() {
    let lib = "module lib
fn ok(x: u64) -> bool { x > 1 }
pub type Good = u64 where ok(self);
pub fn same(x: Good) -> u64 { x }";
    let files = [("lib.ax", lib)];
    let main = "module main\nimport lib;\nfn main() -> u64 { let g: Good = VALUE; same(g) }";
    let (out, _) = workspace(&main.replace("VALUE", "2"), &files, &["check"], 0);
    assert!(out.contains("Proven (SMT_T1)  main"), "{out}");
    let (out, _) = workspace(&main.replace("VALUE", "1"), &files, &["check"], 2);
    assert!(out.contains("Proof Failed"), "{out}");
    let other = "module main
import lib;
type Mine = u64 where lib::ok(self);
fn main() -> u64 { 0 }";
    let (out, _) = workspace(other, &files, &["check"], 2);
    assert!(out.contains("[PRIVATE_SYMBOL_ACCESS]"), "{out}");
}

#[test]
fn the_methods_of_a_trait_are_as_visible_as_the_trait() {
    let lib = "module lib
        pub struct Account { balance: u64 }
        pub struct Box<T> { pub v: T }
        trait Internal { fn reset(mut self); fn twice(self) -> u64; fn zero() -> u64; }
        impl Internal for Account {
            fn reset(mut self) { self.balance = 0; }
            fn twice(self) -> u64 { self.balance * 2 }
            pub fn zero() -> u64 { 0 }
        }
        trait Size { fn size(self) -> u64; }
        impl<T> lib::Size for Box<T> { fn size(self) -> u64 { 9 } }
        pub trait Open { fn four(self) -> u64; fn one() -> u64; }
        impl Open for Account { fn four(self) -> u64 { self.twice() * 2 } fn one() -> u64 { 1 } }
        trait Show { fn show(self) -> str; }
        impl Show for Account { fn show(self) -> str { \"acc\" } }
        trait Eq { fn eq(self, o: Account) -> bool; }
        impl Eq for Account { fn eq(self, o: Account) -> bool { true } }
        pub fn open(n: u64) -> Account { new Account { balance: n } }
        pub fn bounded<T: Internal>(x: T) -> u64 { x.twice() }
        pub fn sized<T: Size>(x: T) -> u64 { x.size() }
        pub fn same() -> u64 {
            let mut a = open(3);
            a.reset();
            let add = |n| n + a.twice();
            add(4) + Account.zero()
        }";
    let files = [("lib.ax", lib)];
    let mut wrong = Vec::new();
    for body in [
        "fn main() -> u64 { let mut a = open(5); a.reset(); 0 }",
        "fn main() -> u64 { open(5).twice() }",
        "fn main() -> u64 { Account.zero() }",
        "fn main() -> u64 { lib::Account.zero() }",
        "fn main() -> u64 { let a = open(5); Internal.twice(a) }",
        "fn main() -> u64 { let a = open(5); lib::Internal.twice(a) }",
        "fn main() -> u64 { let b = new lib::Box<u64> { v: 1 }; b.size() }",
        "fn main() -> u64 { open(1).show().len() }",
        "fn main() -> u64 { let a = open(5); let add = |n| n + a.twice(); add(1) }",
        "fn run(h: fn(Account) -> u64) -> u64 { h(open(4)) } fn main() -> u64 { run(|x| x.twice()) }",
        "fn k<T>(x: T) -> u64 { x.twice() } fn main() -> u64 { k(open(4)) }",
        "struct W<T> { v: T } impl<T> W<T> { fn go(self) -> u64 { self.v.twice() } }
         fn main() -> u64 { let w = new W<Account> { v: open(4) }; w.go() }",
        "fn q(a: Account) -> u64 requires { a.twice() > 1 } { 1 } fn main() -> u64 { q(open(4)) }",
    ] {
        let found = errors(&format!("module main\nimport lib;\n{body}"), &files);
        if !found
            .iter()
            .any(|(code, ..)| code == "PRIVATE_SYMBOL_ACCESS")
        {
            wrong.push((body, found));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // The trait of this module has the name of the private one.
    let main = "module main
        import lib;
        struct Own { n: u64 }
        trait Internal { fn twice(self) -> u64; }
        impl Internal for Own { fn twice(self) -> u64 { self.n * 2 } }
        trait Three { fn three(self) -> u64; }
        impl Three for Account { fn three(self) -> u64 { 3 } }
        fn main() -> u64 {
            let (a, own) = (open(5), new Own { n: 2 });
            if a.four() + Account.one() != 21 { return 1; }
            if bounded(open(5)) + sized(new lib::Box<u64> { v: 1 }) != 19 { return 2; }
            if same() != 4 { return 3; }
            if own.twice() + a.three() != 7 { return 4; }
            if open(5) == open(5) { 42 } else { 5 }
        }";
    agree_in(main, &files, 42);
}

#[test]
fn an_effect_of_two_imports_is_named_with_its_module() {
    let module = |name: &str, n: u64| {
        format!(
            "module {name}\ntable Accounts {{ x: u64 }}\npub fn f() -> u64 uses {{ Accounts }} {{ {n} }}"
        )
    };
    let (a, b) = (module("a", 1), module("b", 2));
    let files = [("a.ax", &a[..]), ("b.ax", &b)];
    let main =
        "module main\nimport a;\nimport b;\nfn main() -> u64 uses { b::Accounts } { b::f() }";
    agree_in(main, &files, 2);
    let main = main.replace("b::Accounts", "Accounts");
    let (out, _) = workspace(&main, &files, &["check"], 2);
    let error = "[AMBIGUOUS_NAME] 4:1: Accounts — 'Accounts' can be 'a::Accounts' or 'b::Accounts'";
    assert!(out.contains(error), "{out}");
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
        impl JsonObj { fn new() -> JsonObj { new JsonObj { v: 41 } } }
        enum Option { No, Yes }
        enum Result { Lost, Won { n: u64 } }
        fn abs(x: i64) -> i64 { 1000 }
        fn max(a: i64, b: i64) -> i64 { 90 }
        fn won(r: Result) -> u64 { match r { Result.Lost => 1, Result.Won as w => w.n } }
        fn main() -> u64 {
            let b = new Bytes { n: 2 };
            if b.n * 10 + lib::bytes(\"abc\") != 23 { return 1; }
            let o = Option.Yes;
            let k = match o { Option.No => 1, Option.Yes => 2 };
            let m = match lib::some(9) { Some(v) => v, None => 0 };
            if k * 10 + m != 29 { return 2; }
            let n = match lib::next(9) { Ok(v) => v, Err(e) => 100 };
            if n * 100 + won(new Result.Won { n: 7 }) * 10 + won(Result.Lost) != 1071 { return 3; }
            let j = JsonObj.new();
            if j.v * 10 + lib::json() != 410 { return 4; }
            if abs(3) + max(3, 9) + std_math::max(3, 9) != 1099 { return 5; }
            if lib::min(1) != 80 { return 6; }
            42
        }";
    agree_in(main, &[("lib.ax", lib)], 42);

    let main = "module main
        struct Bytes { n: u64 }
        impl Bytes { fn len(self) -> u64 { self.n + 1 } }
        enum Option<T> { Some { value: T }, None }
        fn f(b: bool) -> Option<u64> { if b { return Some(4); } None }
        fn main() -> u64 { let b = new Bytes { n: 6 }; let o = match f(true) { Some(v) => v, None => 0 }; b.len() * 10 + o }";
    agree_in(main, &[], 74);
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
    // The interpreter has these two, but not the JIT.
    let labs = [
        (
            "a.ax",
            "module a
             type Long = i64;
             pub extern fn labs(x: Long) -> i64 uses { Ffi };
             pub extern fn abs(x: i64) -> i64 uses { Ffi };",
        ),
        (
            "b.ax",
            "module b\npub extern fn labs(x: i64) -> i64 uses { Ffi };",
        ),
    ];
    let main = "module main
        import a;
        import b;
        fn main() -> i64 uses { Ffi } { sanitize(a::labs(-3)) * 100 + sanitize(b::labs(-1)) * 10 + sanitize(a::abs(-4)) }";
    runs_in(main, &labs, &[&["run"], ALL[ALL.len() - 1]], "314");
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
    "fn $() -> u64 { let r = new @R { v: 1 }; 1 }",
    "fn $() -> u64 { @R.new() }",
    "fn $() -> u64 { let s = new @S.B { v: 1 }; 1 }",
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
    let private = library("lib", "");
    let empty = "module lib\npub fn open() -> u64 { 1 }";
    let two = library("two", "pub ");
    let between = "module between\nimport lib;\npub fn open() -> u64 { 1 }";
    let mut wrong = Vec::new();
    for (code, imports, prefix, lib, uses) in [
        ("PRIVATE_SYMBOL_ACCESS", "lib", "", &private[..], &[][..]),
        ("PRIVATE_SYMBOL_ACCESS", "lib", "lib::", &private, &[]),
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
    let private = library("two", "");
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
