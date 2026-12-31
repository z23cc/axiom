//! A name has one definition. No engine picks one of two.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{agree, ENGINES};
use support::{cli, workspace};

/// The parser makes up names for tuples, map literals and loops, one inside of the other here.
#[test]
fn a_name_that_the_parser_makes_up_hides_no_other_name() {
    let source = "module m
fn swap(p: (u64, u64)) -> (u64, u64) { let (a, b) = p; let (c, d) = (b, a); (c, d) }
fn own(p: (u64, u64)) -> u64 {
    let own_tuple = 40;
    let own_map = 1;
    let (a, b) = p;
    let m = new Map { 1: 2 };
    own_tuple + a + b + own_map + m.get(1)
}
fn nested(p: (u64, u64)) -> u64 {
    let (a, b) = swap(p);
    let outer = new Map {
        a: if a > 0 { let (x, y) = swap((a, b)); let inner = new Map { x: y }; inner.get(x) } else { 0 },
        5: b
    };
    let mut sum = 0;
    for (k, v) in outer {
        let pair = [k, v];
        for (i, w) in pair.enumerate() { let (s, t) = (i, w); sum += s * 10 + t; }
    }
    sum
}
fn main() -> u64 { let (a, b) = swap((3, 4)); a * 1000 + b * 100 + own((1, 2)) + nested((6, 7)) }
";
    // The formatter refuses such names, and its test formats each program that stands in a test.
    let source = source.replace("own_tuple", "__tup_0");
    agree(&source.replace("own_map", "__map_lit_1"), 4391);
}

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
         fn main() -> u64 { let s = new S { v: 1 }; let secret = 4; s.taint(2) * 10 + secret }",
        ENGINES,
        "34",
    );
}

#[test]
fn a_table_cannot_have_the_name_of_a_built_in_module_with_a_method_of_tables() {
    let lib = "module lib\npub fn f(s: str) -> u64 { Str.len(s) }";
    for kind in ["table", "durable table"] {
        let program = |name: &str, import: &str, value: &str| {
            format!(
                "module main\n{import}\n{kind} {name} {{ n: u64 }}
                 fn main() -> u64 uses {{ {name} }} {{
                     let k = {name}.insert(7);
                     {name}[k].n * 100 + {name}.len() * 10 + {value}
                 }}"
            )
        };
        for name in ["Str", "Out"] {
            for (import, value) in [("", "1"), ("import lib;", "lib::f(\"odd\")")] {
                let main = program(name, import, value);
                for args in [&["check"][..], &["run"], &["run", "--jit"]] {
                    let (out, err) = workspace(&main, &[("lib.ax", lib)], args, 2);
                    let out = out + &err;
                    assert!(out.contains("[DUPLICATE_DEFINITION] 3:"), "{main}\n{out}");
                    let message = format!("table '{name}' has the name of a built-in type");
                    assert!(out.contains(&message), "{main}\n{out}");
                }
            }
        }
        for name in ["Clock", "Json", "Net", "AuditLog"] {
            for (import, value) in [("", "3"), ("import lib;", "lib::f(\"odd\")")] {
                let main = program(name, import, value);
                engines::runs_in(&main, &[("lib.ax", lib)], engines::ALL, "713");
            }
        }
    }
}

#[test]
fn names_that_do_not_meet_are_no_duplicates() {
    for (source, value) in [
        (
            "module m
             enum Option { A, B }
             fn main() -> u64 { let o = Option.B; match o { Option.A => 1, Option.B => 2 } }",
            "2",
        ),
        (
            "module m
             struct S { f: u64 }
             impl S { fn f(self) -> u64 { self.f + 1 } }
             fn f() -> u64 { 3 }
             test \"f\" { assert(f() == 3); }
             fn main() -> u64 { let s = new S { f: 1 }; s.f() * 10 + f() }",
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
        fn main() -> u64 { let s = new S { v: 7 }; a::fa() * 10 + s.m() + c::fc() }";
    let a = "module a
        import c;
        trait T { fn m(self) -> u64; }
        struct S { w: u64 }
        impl T for S { fn m(self) -> u64 { self.w + 1 } }
        pub fn fa() -> u64 { let s = new S { w: 1 }; s.m() + c::fc() }";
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
fn a_test_uses_the_private_parts_of_its_own_module_only() {
    let lib = "module lib
        pub struct S { priv a: u64 }
        impl S { priv fn twice(self) -> u64 { self.a * 2 } }
        pub fn make() -> S { new S { a: 4 } }
        test \"private\" { let s = new S { a: 1 }; assert(s.a + s.twice() == 3); }";
    let main = "module main
import lib;
fn main() -> u64 { 1 }
test \"main\" { let s = lib::make(); assert(1 == 1); }";
    let files = [("lib.ax", lib)];
    workspace(main, &files, &["check"], 0);
    let (out, _) = workspace(main, &files, &["test"], 0);
    assert!(out.contains("test result: 2 passed; 0 failed"), "{out}");
    let reads = main.replace("1 == 1", "s.a == 4");
    let (out, _) = workspace(&reads, &files, &["check"], 2);
    let faults: Vec<_> = out.lines().filter(|line| line.contains('✗')).collect();
    assert_eq!(faults.len(), 1, "{out}");
    assert!(
        faults[0].contains("[PRIVATE_FIELD_ACCESS] 4:45: test::main"),
        "{out}"
    );
}

#[test]
fn the_server_that_split_writes_uses_an_extern_function_and_types_of_an_import() {
    let root = std::env::temp_dir().join(format!("axiom-names-split-{}", std::process::id()));
    let main = "module main
        import lib;
        fn main() -> i64 uses { Ffi } { 
            let p = new lib::P { v: new lib::S.B { n: sanitize(lib::labs(-4)) } };
            match p.v { lib::S.A => 0, lib::S.B as b => b.n * 10 + lib::f(lib::S.A) }
        }
        @client fn add(a: u64) -> u64 { a + 1 }";
    let lib = "module lib
        pub extern fn labs(x: i64) -> i64 uses { Ffi };
        pub enum S { A, B { n: i64 } }
        pub struct P { v: S }
        pub fn f(s: S) -> i64 uses { Ffi } { match s { S.A => sanitize(labs(-3)), S.B as b => b.n } }";
    support::write_files(&root, &[("main.ax", main), ("lib.ax", lib)]);
    let mut split = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
    split.args(["split", "main.ax", "-o", "out"]);
    let (status, out, err) = support::process::run(split, &root);
    let server = std::fs::read_to_string(root.join("out/server.ax"));
    std::fs::remove_dir_all(&root).unwrap();
    assert!(status.success(), "{out}{err}");
    let native: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];
    engines::runs(&server.unwrap(), &[&["run"], native], "43");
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

/// `loads` and the modules of the package with `manifest` and `files`, or the error.
fn package(name: &str, manifest: &str, files: &[(&str, &str)]) -> String {
    let root = std::env::temp_dir().join(format!("axiom-names-{name}-{}", std::process::id()));
    for (file, text) in files.iter().chain([&("axiom.toml", manifest)]) {
        let file = root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let loaded = axiom::workspace::load_workspace(&root);
    std::fs::remove_dir_all(&root).unwrap();
    match loaded {
        Ok(ws) => format!("loads {:?}", ws.files.into_keys().collect::<Vec<_>>()),
        Err(message) => message,
    }
}

#[test]
fn the_manifest_and_the_imports_name_one_file_or_give_an_error() {
    let main = ("src/main.ax", "module main\nfn main() -> u64 { 1 }");
    let other = ("src/other.ax", "module other\nfn main() -> u64 { 2 }");
    let x = ("x.ax", "module x\npub fn f() -> u64 { 1 }");
    let y = ("y.ax", "module y\npub fn f() -> u64 { 2 }");
    let a = ("a/util.ax", "module a_util\npub fn f() -> u64 { 1 }");
    let b = ("b/util.ax", "module b_util\npub fn f() -> u64 { 2 }");
    let by_path = "module main\nimport dep;\nfn main() -> u64 { dep::f() }";
    let by_alias = "module main\nimport x as q;\nimport y as q;\nfn main() -> u64 { q::f() }";
    let by_name = "module main\nimport a::util;\nimport b::util;\nfn main() -> u64 { util::f() }";
    let mut wrong = Vec::new();
    for (manifest, files, expected) in [
        (
            "[package]\nentry = 'src/other.ax'",
            &[main, other][..],
            "loads [\"other\"]",
        ),
        (
            "[package]\nentry = \"src/app.ax\"",
            &[main],
            "the `entry` of `[package]`",
        ),
        (
            "[dependencies]\ndep = { old_path = \"y.ax\", path = \"x.ax\" }",
            &[("main.ax", by_path), x, y],
            "loads [\"main\", \"x\"]",
        ),
        (
            "[dependencies]\npkg = \"vendor\"",
            &[
                (
                    "main.ax",
                    "module main\nimport pkg::sub;\nfn main() -> u64 { f() }",
                ),
                ("vendor/sub.ax", "module outside\npub fn f() -> u64 { 1 }"),
                (
                    "vendor/src/sub.ax",
                    "module inside\npub fn f() -> u64 { 2 }",
                ),
            ],
            "loads [\"inside\", \"main\"]",
        ),
        (
            "",
            &[("main.ax", by_alias), x, y],
            "module 'main' imports both 'x' and 'y' as 'q'",
        ),
        (
            "",
            &[("main.ax", by_name), a, b],
            "module 'main' imports both 'a_util' and 'b_util' as 'util'",
        ),
    ] {
        let found = package("resolution", manifest, files);
        if !found.contains(expected) {
            wrong.push((expected, found));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_file_cannot_be_a_module_of_the_standard_library() {
    let main = "module main
        import dep;
        import std_math;
        fn main() -> i64 { std_math::max(1, 2) }";
    let dep = "module std_math\npub fn max(a: i64, b: i64) -> i64 { 0 }";
    let alone = "module main\nfn main() -> i64 { std_math::max(1, 2) }";
    let message = "declares module 'std_math', which is a module of the standard library";
    for files in [
        [("main.ax", main), ("dep.ax", dep)],
        [("a.ax", dep), ("b.ax", alone)],
    ] {
        let found = package("std", "", &files);
        assert!(found.contains(message), "{found}");
    }
}

#[test]
fn an_error_in_an_imported_file_names_the_file() {
    let main = "module main\nimport lib;\nfn main() -> u64 { lib::say(1) + missing }";
    let lib = "module lib\n\n\n\n\npub fn say(x: u64) -> u64 { x + absent }";
    let check = |args| workspace(main, &[("lib.ax", lib)], args, 2).0;
    let text = check(&["check"]);
    let json: serde_json::Value = serde_json::from_str(&check(&["check", "--json"])).unwrap();
    let errors = json["tier0_diagnostics"].as_array().unwrap().iter();
    let errors: Vec<_> = errors
        .filter(|e| e["code"] == "UNKNOWN_VAR")
        .map(|e| (e["file"].as_str(), e["line"].as_u64()))
        .collect();
    assert_eq!(
        (
            text.contains("[UNKNOWN_VAR] lib.ax:6:"),
            text.contains("[UNKNOWN_VAR] 3:"),
            errors
        ),
        (
            true,
            true,
            vec![(Some("lib.ax"), Some(6)), (Some("main.ax"), Some(3))]
        ),
        "{text}"
    );
}

#[test]
fn an_error_names_the_file_that_has_its_line() {
    let shapes = "module lib
struct Circle { r: u64 }
impl Circle {
    fn new(r: u64) -> Circle { new Circle { r: r } }
    fn area(self) -> u64 { self.r * self.r * 3 }
}";
    let square = "module main
import lib;
struct Square { w: u64 }
impl Square {
    fn new(w: u64) -> Square { new Square { w: w, h: 1 } }
    fn area(self) -> u64 { self.w * self.q }
}
fn main() -> u64 { 0 }";
    let mut wrong = Vec::new();
    for (main, lib, expected) in [
        (
            "module main\nimport lib;\nfn main() -> u64 {\n    hidden()\n}",
            "module lib\npriv fn hidden() -> u64 {\n    1\n}",
            "[PRIVATE_SYMBOL_ACCESS] 4:5: hidden ",
        ),
        (
            "module main
import lib;
struct Bar { y: u64 }
impl Bar {
    fn new() -> Bar {
        let bad: u64 = \"oops\";
        new Bar { y: bad }
    }
}
fn main() -> u64 { 0 }",
            "module lib\nstruct Foo { x: u64 }\nimpl Foo {\n    fn new() -> Foo { new Foo { x: 1 } }\n}",
            "[TYPE_MISMATCH] 6:9: new ",
        ),
        (
            "module main\nimport lib;\nfn main() -> u64 {\n    ok()\n}",
            "module lib\npub fn ok() -> u64 { 1 }\ntest \"bad\" {\n    let x: u64 = \"wrong\";\n}",
            "[TYPE_MISMATCH] lib.ax:4:5: test::bad ",
        ),
        (square, shapes, "[UNKNOWN_FIELD] 5:36: new "),
        (square, shapes, "[UNKNOWN_FIELD] 6:42: area "),
    ] {
        let (out, _) = workspace(main, &[("lib.ax", lib)], &["check"], 2);
        if !out.contains(expected) {
            wrong.push((expected, out));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_error_that_can_be_in_two_files_names_both() {
    let lib = "module lib
struct Circle { r: u64 }
impl Circle {
    fn new(r: u64) -> Circle {
        let bad: u64 = \"oops\";
        new Circle { r: r }
    }
}";
    let main = "module main
import lib;
struct Square { w: u64 }
impl Square { fn new(w: u64) -> Square {
        let fine: u64 = w * 2 + 1;
        new Square { w: fine }
    }
}
fn main() -> u64 { 0 }";
    let check = |args| workspace(main, &[("lib.ax", lib)], args, 2).0;
    let text = check(&["check"]);
    let json: serde_json::Value = serde_json::from_str(&check(&["check", "--json"])).unwrap();
    let error = &json["tier0_diagnostics"][0];
    assert_eq!(
        (
            text.contains("[TYPE_MISMATCH] lib.ax or main.ax:5:9: new "),
            error["file"].as_str(),
            error["line"].as_u64()
        ),
        (true, Some("lib.ax or main.ax"), Some(5)),
        "{text}"
    );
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

#[test]
fn imports_cannot_declare_constructors_even_with_a_module_prefix() {
    let lib = "module lib\npub fn Some(x: u64) -> u64 { x }";
    let main = "module main\nimport lib;\nfn main() -> u64 { lib::Some(7) }";
    let (_, err) = workspace(main, &[("lib.ax", lib)], &["check"], 1);
    assert!(
        err.contains("lib.ax") && err.contains("reserved for the Option constructor"),
        "{err}"
    );
    let lib = lib.replace("Some", "some");
    let main = "module main\nimport lib;\nfn main() -> u64 { match Some(lib::some(7)) { Some(x) => x, None => 0 } }";
    engines::runs_in(main, &[("lib.ax", &lib)], ENGINES, "7");
}

#[test]
fn a_table_of_the_entry_does_not_take_a_built_in_name_from_an_import() {
    let lib = "module lib
        pub fn half(n: u64) -> Result<u64, str> {
            if n % 2 == 0 { new Result<u64, str>.Ok { value: n / 2 } } else { new Result<u64, str>.Err { error: \"odd\" } }
        }
        pub fn code(n: u64) -> u64 {
            match half(n) { Result<u64, str>.Ok as o => o.value, Result<u64, str>.Err as e => 9 }
        }
        pub fn now() -> u64 uses { Clock } { Clock.now_ms() }";
    for table in ["Result", "Clock", "Json"] {
        let main = format!(
            "module main
             import lib;
             import std_json_value;
             durable table {table} {{ score: u64 }}
             fn main() -> u64 uses {{ {table}, Clock }} {{
                 let k = {table}.insert(7);
                 if lib::now() == 0 {{ return 0; }}
                 {table}[k].score * 100 + lib::code(8) * 10 + lib::code(3)
             }}"
        );
        engines::runs_in(&main, &[("lib.ax", lib)], ENGINES, "749");
    }
}

#[test]
fn two_variables_of_an_import_that_are_renamed_get_two_names() {
    let main = "module main
        import lib;
        table data { n: u64 }
        table data__local { n: u64 }
        fn main() -> u64 { lib::f(1, 2) * 10000 + lib::g(2, 1) * 100 + lib::h(1) }";
    let lib = "module lib
        pub fn f(data: u64, data__local: u64) -> u64 { data * 10 + data__local }
        pub fn g(data__local: u64, data: u64) -> u64 { data * 10 + data__local }
        pub fn h(data: u64) -> u64 { let add = |data| data + 1; let data__local = add(1); data * 10 + data__local }";
    engines::runs_in(main, &[("lib.ax", lib)], ENGINES, "121212");
    let one = main.replace("table data__local { n: u64 }", "");
    engines::runs_in(&one, &[("lib.ax", lib)], ENGINES, "121212");
}

#[test]
fn an_import_cannot_use_a_table_of_the_entry_that_it_does_not_define() {
    let lib = "module lib\npub fn f() -> u64 uses { T } { let k = T.insert(9); T.sum(n) }";
    for tables in [&["T"][..], &["T", "lib__T"], &["T", "lib__T", "lib__T_"]] {
        let definitions: Vec<_> = tables
            .iter()
            .map(|table| format!("durable table {table} {{ n: u64 }}"))
            .collect();
        let main = format!(
            "module main\nimport lib;\n{}\nfn main() -> u64 uses {{ {} }} {{ lib::f() }}",
            definitions.join("\n"),
            tables.join(", ")
        );
        for args in ENGINES {
            let (out, err) = workspace(&main, &[("lib.ax", lib)], args, 2);
            assert!((out + &err).contains("[UNKNOWN_RECEIVER] 2:"), "{main}");
        }
    }
}

#[test]
fn a_new_package_allows_the_console_and_passes_its_check() {
    let root = std::env::temp_dir().join(format!("axiom-init-{}", std::process::id()));
    let axiom = |command: &str| {
        let mut axiom = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
        axiom.arg(command).arg(&root).output().unwrap()
    };
    let (init, check) = (axiom("init"), axiom("check"));
    let manifest = std::fs::read_to_string(root.join("axiom.toml")).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(init.status.success() && check.status.success(), "{check:?}");
    let manifest: toml::Table = manifest.parse().unwrap();
    assert_eq!(
        manifest["capabilities"]["allow"].as_array().unwrap(),
        &["Console".into()]
    );
}

#[test]
fn module_names_remain_reserved_across_independent_function_scopes() {
    agree(
        "module shadow
fn value() -> u64 { 7 }
fn left(x: u64) -> u64 {
 let value = x;
 let a = if x > 1 { let value = x + 3; value } else { value };
 value + a
}
fn right(value: u64) -> u64 {
 let x = value;
 let y = if x > 0 { let value = x + 2; value } else { x };
 value + y
}
fn main() -> u64 { left(4) + right(5) + value() }
",
        30,
    );
}

#[test]
fn smt_fallback_shows_the_take_call_without_the_generated_live_flag() {
    let source = "module m
struct D { n: u64 }
impl Drop for D { fn drop(self) { 1 / 1; } }
fn eat(take v: Vec<u64>) -> u64 { 1 }
fn f(b: bool) -> u64 ensures |r| { r <= 1 } {
    let d = new D { n: 1 };
    let v = [1];
    let n = if b { eat(take v) } else { 0 };
    n
}
fn main() -> u64 { f(true) }";
    let text = cli(source, &["check", "--no-cache"], 2).0;
    let json = cli(source, &["check", "--json", "--no-cache"], 2).0;
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    let verification = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["symbol"].as_str().unwrap().starts_with("m.f#"))
        .unwrap();
    assert_eq!(verification["status"], "FALLBACK_SIM", "{json}");
    for output in [text.as_str(), verification["note"].as_str().unwrap()] {
        assert!(output.contains("eat(take v)"), "{output}");
        assert!(!output.contains("__ax_live_"), "{output}");
    }
}

#[test]
fn counterexample_preserves_a_temporary_looking_parameter_with_user_drop() {
    let source = "module names
        struct D { n: u64 }
        impl Drop for D { fn drop(self) { 1 / 1; } }
        fn f(__ax_tmp_3: u64) -> u64 ensures |r| { r != 7 } {
            let d = new D { n: __ax_tmp_3 };
            d.n
        }
        fn main() -> u64 { f(7) }";
    let (out, _) = cli(source, &["check", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["status"], "PROOF_FAILED", "{out}");
    let failed = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["status"] == "PROOF_FAILED")
        .expect("expected a failed proof for f");
    let counterexample = &failed["counterexample"];
    assert_eq!(counterexample["fault"], "postcondition_violated");
    assert_eq!(
        counterexample["minimal_counterexample"],
        serde_json::json!({"__ax_tmp_3": "7"})
    );
}

#[test]
fn drop_fault_preserves_shadowed_self_in_text_and_json() {
    let source = "module m
        struct D { n: u64 }
        impl Drop for D { fn drop(self) { let self = self.n; 1 / self; } }
        fn mk(n: u64) -> D { new D { n: n } }
        fn f() ensures { true } { mk(0); }
        fn main() { f() }";
    let expected = "div_by_zero on (1 / self)";
    let (text, _) = cli(source, &["check"], 2);
    let fault = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("fault:"))
        .map(str::trim);
    assert_eq!(fault, Some(expected), "{text}");
    assert!(!text.contains("$local_"), "{text}");

    let (out, _) = cli(source, &["check", "--json"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let failed = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["status"] == "PROOF_FAILED")
        .expect("expected a failed proof for f");
    assert_eq!(failed["counterexample"]["fault"], expected, "{out}");
    assert!(!out.contains("$local_"), "{out}");
}

#[test]
fn smt_fallback_shows_the_source_call_without_generated_drop_names() {
    let source = "module m
struct D { n: u64 }
impl Drop for D { fn drop(self) { 1 / self.n; } }
fn mk(n: u64) -> D { new D { n: n } }
fn f() -> bool ensures { true } {
    let z = true || mk(0).n == 0;
    let y = false || mk(0).n == 0;
    y
}
fn main() -> bool { f() }";
    let text = cli(source, &["check", "--no-cache"], 2).0;
    let json = cli(source, &["check", "--json", "--no-cache"], 2).0;
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    let verification = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["symbol"].as_str().unwrap().starts_with("m.f#"))
        .unwrap();
    assert_eq!(verification["status"], "FALLBACK_SIM", "{json}");
    for output in [text.as_str(), verification["note"].as_str().unwrap()] {
        assert!(output.contains("mk(0)"), "{output}");
        assert!(
            !output.contains("__ax_") && !output.contains("D__drop"),
            "{output}"
        );
    }
}

#[test]
fn uncontracted_call_names_the_drop_method_at_the_inlining_limit() {
    let source = "module m
struct D { n: u64 }
impl Drop for D { fn drop(self) { 1 / self.n; } }
fn a() { let d = new D { n: 1 }; }
fn b() { a(); }
fn c() { b(); }
fn d() { c(); }
fn f() ensures { true } { d(); }
fn main() { f(); }";
    for output in [
        cli(source, &["check", "--no-cache"], 2).0,
        cli(source, &["check", "--json", "--no-cache"], 2).0,
    ] {
        assert!(
            output.contains("multi-path uncontracted call `D.drop`"),
            "{output}"
        );
        assert!(!output.contains("D__drop"), "{output}");
    }
}

#[test]
fn subtraction_hint_preserves_a_temporary_looking_parameter_with_user_drop() {
    let source = "module m
struct D { n: u64 }
impl Drop for D { fn drop(self) { 1 / 1; } }
fn f(__ax_tmp_3: u64) -> u64 ensures { true } { let d = new D { n: 1 }; __ax_tmp_3 - 1 }";
    let expected = "ensure __ax_tmp_3 >= 1 before subtracting";
    let text = cli(source, &["check", "--no-cache"], 2).0;
    assert!(text.contains(expected), "{text}");

    let out = cli(source, &["check", "--json", "--no-cache"], 2).0;
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let failed = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["status"] == "PROOF_FAILED")
        .expect("expected a failed proof for f");
    let hints = failed["counterexample"]["suggested_constraints"]
        .as_array()
        .unwrap();
    assert!(hints.iter().any(|hint| hint == expected), "{out}");
}

#[test]
fn counterexample_distinguishes_table_reads_across_key_reassignment() {
    let source = "module m
table T { v: u64 }
struct D { k: Key<T> }
impl Drop for D { fn drop(self) { 1 / 1; } }
fn mk(k: Key<T>) -> D { new D { k: k } }
fn f(a: Key<T>, b: Key<T>) -> bool uses { T }
    requires { a < T.len(), b < T.len() } ensures |r| { r } {
    let mut x = a;
    let v = T[mk(x).k].v;
    x = b;
    v == T[mk(x).k].v
}";
    let (out, _) = cli(source, &["check", "--json", "--no-cache"], 2);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let failed = report["tier1_verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["status"] == "PROOF_FAILED")
        .expect("expected a failed proof for f");
    let inputs = failed["counterexample"]["minimal_counterexample"]
        .as_object()
        .unwrap();
    assert!(inputs.keys().all(|key| !key.contains("__ax_")), "{out}");
    let values: Vec<_> = inputs
        .iter()
        .filter(|(key, _)| key.contains("old(T[mk(x).k].v)"))
        .map(|(_, value)| value.as_str().unwrap())
        .collect();
    assert_eq!(values.len(), 2, "{out}");
    assert_ne!(values[0], values[1], "{out}");
}
