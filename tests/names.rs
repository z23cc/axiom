//! A name has one definition. No engine picks one of two.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::ENGINES;
use support::{cli, workspace};

#[test]
fn a_second_definition_is_an_error() {
    for (first, second, message) in [
        (
            "fn f() -> u64 { 1 }",
            "fn f() -> u64 { 2 }",
            "function 'f' has the name of the function on line 2",
        ),
        (
            "fn f(x: u64) -> u64 { x }",
            "fn f(x: str) -> u64 { 2 }",
            "function 'f' has the name of the function on line 2",
        ),
        (
            "extern fn abs(x: i64) -> i64;",
            "fn abs(x: i64) -> i64 { x }",
            "function 'abs' has the name of the extern function on line 2",
        ),
        (
            "struct P { a: u64 }",
            "struct P { a: u64, b: u64 }",
            "struct 'P' has the name of the struct on line 2",
        ),
        (
            "struct P { a: u64 }",
            "enum P { A, B }",
            "enum 'P' has the name of the struct on line 2",
        ),
        (
            "type A = u64;",
            "type A = f64;",
            "type 'A' has the name of the type on line 2",
        ),
        (
            "trait T { fn a(self) -> u64; }",
            "trait T { fn b(self) -> u64; }",
            "trait 'T' has the name of the trait on line 2",
        ),
        (
            "table U { id: Key<U>, n: u64 }",
            "table U { id: Key<U>, m: u64 }",
            "table 'U' has the name of the table on line 2",
        ),
        (
            "test \"t\" { assert(1 == 1); }",
            "test \"t\" { assert(1 == 2); }",
            "test 't' has the name of the test on line 2",
        ),
    ] {
        let source = format!("module m\n{first}\n{second}\nfn main() -> u64 {{ 1 }}");
        let out = engines::refused(&source, "DUPLICATE_DEFINITION");
        assert!(out.contains(message), "{source}\n{out}");
        assert!(out.contains("[DUPLICATE_DEFINITION] 3:1:"), "{out}");
    }
    let source = "module m\nfn f() -> u64 { 1 }\nfn f() -> u64 { 2 }\nfn main() -> u64 { f() }";
    for (args, exit) in [(&["run"][..], 2), (&["run", "--jit"], 2), (&["test"], 1)] {
        let (out, err) = cli(source, args, exit);
        let output = out + &err;
        assert!(output.contains("[DUPLICATE_DEFINITION]"), "{output}");
    }
}

#[test]
fn a_function_cannot_have_the_name_of_a_built_in_one() {
    for name in ["assert", "assert_eq", "comptime", "secret", "taint"] {
        for definition in [
            format!("fn {name}(x: u64) -> u64 {{ x + 1 }}"),
            format!("extern fn {name}(x: i64) -> i64;"),
        ] {
            let source = format!("module m\n{definition}\nfn main() -> u64 {{ 1 }}");
            let out = engines::refused(&source, "DUPLICATE_DEFINITION");
            let message = format!("'{name}' has the name of a built-in function");
            assert!(out.contains(&message), "{source}\n{out}");
        }
    }
    // A method is called on a value, and not by its name alone.
    engines::runs(
        "module m
         struct S { v: u64 }
         impl S { fn taint(self, x: u64) -> u64 { self.v + x } }
         fn main() -> u64 { let s = S { v: 1 }; let secret = 4; s.taint(2) * 10 + secret }",
        ENGINES,
        "34",
    );
}

#[test]
fn names_that_do_not_meet_are_no_duplicates() {
    for (source, value) in [
        (
            "module m
             enum Option { A, B }
             fn main() -> u64 { let o = Option.A; match o { A => 1, B => 2 } }",
            "1",
        ),
        (
            "module m
             struct S { f: u64 }
             impl S { fn f(self) -> u64 { self.f + 1 } }
             fn f() -> u64 { 3 }
             test \"f\" { assert(f() == 3); }
             fn main() -> u64 { let s = S { f: 1 }; s.f() * 10 + f() }",
            "23",
        ),
    ] {
        engines::runs(source, ENGINES, value);
    }
    let main = "module main
        import a;
        fn h() -> u64 { 7 }
        fn main() -> u64 { a::fa() * 10 + h() }";
    let a = "module a
        priv fn h() -> u64 { 1 }
        pub fn fa() -> u64 { h() }";
    for args in ENGINES {
        let (out, _) = workspace(main, &[("a.ax", a)], args, 0);
        assert!(out.trim_end().ends_with(" 17"), "{args:?}: {out}");
    }
    // Two modules have a type and a trait of the same name, and both import a third module.
    let main = "module main
        import a;
        import c;
        trait T { fn m(self) -> u64; }
        struct S { v: u64 }
        impl T for S { fn m(self) -> u64 { self.v } }
        fn main() -> u64 { let s = S { v: 7 }; a::fa() * 10 + s.m() + c::fc() }";
    let a = "module a
        import c;
        trait T { fn m(self) -> u64; }
        struct S { w: u64 }
        impl T for S { fn m(self) -> u64 { self.w + 1 } }
        pub fn fa() -> u64 { let s = S { w: 1 }; s.m() + c::fc() }";
    let c = "module c\npub fn fc() -> u64 { 1 }";
    for args in ENGINES {
        let (out, _) = workspace(main, &[("a.ax", a), ("c.ax", c)], args, 0);
        assert!(out.trim_end().ends_with(" 38"), "{args:?}: {out}");
    }
}

#[test]
fn the_tests_of_every_module_run() {
    let main = "module main
        import a;
        fn main() -> u64 { a::fa() }
        test \"one\" { assert(fa() == 1); }
        test \"main\" { assert(1 == 1); }";
    let a = |value: u64| {
        format!(
            "module a
             pub fn fa() -> u64 {{ 1 }}
             test \"one\" {{ assert(fa() == {value}); }}
             test \"a\" {{ assert(2 == 2); }}"
        )
    };
    let (out, _) = workspace(main, &[("a.ax", &a(1))], &["test"], 0);
    for name in ["one", "main", "a::one", "a"] {
        assert!(out.contains(&format!("test \"{name}\" ... ok")), "{out}");
    }
    let (out, _) = workspace(main, &[("a.ax", &a(2))], &["test"], 1);
    assert!(out.contains("test \"a::one\" ... FAILED"), "{out}");
    assert!(out.contains("test \"one\" ... ok"), "{out}");
}

#[test]
fn two_files_cannot_be_the_same_module() {
    let files = [
        ("a.ax", "module util\npub fn fa() -> u64 { 1 }"),
        ("b.ax", "module util\npub fn fb() -> u64 { 2 }"),
    ];
    let main = "module main
        import a;
        import b;
        fn main() -> u64 { 1 }";
    let (_, err) = workspace(main, &files, &["check"], 1);
    assert!(err.contains("module 'util' has two files"), "{err}");
    assert!(err.contains("a.ax") && err.contains("b.ax"), "{err}");
}

#[test]
fn aliases_remain_local_to_importers_of_shared_modules() {
    let main = "module main
        import a;
        import b;
        fn main() -> u64 { a::value() * 10 + b::value() }";
    let modules = [
        (
            "a.ax",
            "module a
            import x as local;
            import common;
            pub fn value() -> u64 { local::n() + common::base() }",
        ),
        (
            "b.ax",
            "module b
            import y as local;
            import common;
            pub fn value() -> u64 { local::n() + common::base() }",
        ),
        ("x.ax", "module x\npub fn n() -> u64 { 1 }"),
        ("y.ax", "module y\npub fn n() -> u64 { 2 }"),
        ("common.ax", "module common\npub fn base() -> u64 { 3 }"),
    ];
    for args in ENGINES {
        let (out, _) = workspace(main, &modules, args, 0);
        assert!(out.trim_end().ends_with(" 45"), "{args:?}: {out}");
    }
}
