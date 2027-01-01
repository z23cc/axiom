use crate::support;
use crate::temp::temp_folder;

use axiom::ai::syntax_fix::{respell, respell_markdown, respell_rust, respell_shell};
use axiom::doc::diagnostics;
use axiom::parser::parse_module;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The code of a rule, an old spelling and the new one.
const RULES: [(&str, &str, &str); 27] = [
    (
        "SYNTAX_FIELD_INIT",
        "struct P { x: u64, y: u64 } fn f(x: u64) -> P { new P { x: x, y: x + 1 } }",
        "struct P { x: u64, y: u64 } fn f(x: u64) -> P { new P { x, y: x + 1 } }",
    ),
    (
        "SYNTAX_IF_SEMICOLON",
        "fn f(a: u64) -> u64 { if a > 1 { g(); }; if a > 2 { g(); } else { g(); }; a }",
        "fn f(a: u64) -> u64 { if a > 1 { g(); } if a > 2 { g(); } else { g(); } a }",
    ),
    (
        "SYNTAX_IMPORT_SEMICOLON",
        "import std_bytes // bytes\nimport std_json as json\nfn f() {}",
        "import std_bytes; // bytes\nimport std_json as json;\nfn f() {}",
    ),
    (
        "SYNTAX_MAP_TYPE",
        "struct S { m: Map } fn f(v: Vec<Map>) {}",
        "struct S { m: Map<u64, u64> } fn f(v: Vec<Map<u64, u64>>) {}",
    ),
    (
        "SYNTAX_NUMBER",
        "fn f() -> u64 { 0XfF + 0B1 + 0O7 + 007 + 00 + 0_1 }",
        "fn f() -> u64 { 0xfF + 0b1 + 0o7 + 7 + 0 + 1 }",
    ),
    (
        "SYNTAX_NUMBER",
        "fn f() -> str { f\"é\\t{0X1F}\" }",
        "fn f() -> str { f\"é\\t{0x1F}\" }",
    ),
    (
        "SYNTAX_PAYLOAD_PATTERN",
        "fn f(o: Option<u64>) -> u64 { match o { Some => 1, None => 0 } }",
        "fn f(o: Option<u64>) -> u64 { match o { Some(_) => 1, None => 0 } }",
    ),
    (
        "SYNTAX_PAYLOAD_PATTERN",
        "fn f(o: Result<u64, str>) -> u64 { match o { Ok | Err => 1 } }",
        "fn f(o: Result<u64, str>) -> u64 { match o { Ok(_) | Err(_) => 1 } }",
    ),
    (
        "SYNTAX_PRIV",
        "struct S { priv x: u64, pub y: u64 } impl S { priv fn f(self) -> u64 { self.x } }",
        "struct S { x: u64, pub y: u64 } impl S { fn f(self) -> u64 { self.x } }",
    ),
    (
        "SYNTAX_PRIV",
        "priv type T = u64; priv /* c */ fn f() -> T { 1 }\npriv\nextern fn g() -> u64;",
        "type T = u64;  /* c */ fn f() -> T { 1 }\nextern fn g() -> u64;",
    ),
    (
        "SYNTAX_PRIV",
        "table Rows { priv x: u64 } enum E { A { priv n: u64 } } trait T { priv fn f(self) -> u64; } effect L { priv fn n(); fn m(); }",
        "table Rows { x: u64 } enum E { A { n: u64 } } trait T { fn f(self) -> u64; } effect L { fn n(); fn m(); }",
    ),
    (
        "SYNTAX_RANGE_NEW",
        "fn f(a: u64) -> bool { Range.new(Range.new(0, a).len(), 9,).all(|i| i < 9) }",
        "fn f(a: u64) -> bool { ((0..a).len()..9).all(|i| i < 9) }",
    ),
    (
        "SYNTAX_RANGE_NEW",
        "fn f() -> str { f\"{Range.new(0, 3).len()}\" }",
        "fn f() -> str { f\"{(0..3).len()}\" }",
    ),
    (
        "SYNTAX_REPEATED_CLAUSE",
        "fn f(a: u64) -> u64 requires { a > 1, } requires { a < 9 } requires {} { a }",
        "fn f(a: u64) -> u64 requires { a > 1, a < 9} { a }",
    ),
    (
        "SYNTAX_REPEATED_CLAUSE",
        "fn f(a: u64) -> u64\n    requires { a > 1 } // one\n    requires { a < 9 }\n{ a }",
        "fn f(a: u64) -> u64\n    requires { a > 1, // one\n        a < 9 }\n{ a }",
    ),
    (
        "SYNTAX_REPEATED_CLAUSE",
        "fn f(a: u64) -> u64 uses { A } uses { B } ensures |r| { r > 1 } ensures |r| { r < 9 } { a }",
        "fn f(a: u64) -> u64 uses { A, B } ensures |r| { r > 1, r < 9 } { a }",
    ),
    (
        "SYNTAX_TEST_NAME",
        "test adds { assert(true); }",
        "test \"adds\" { assert(true); }",
    ),
    (
        "SYNTAX_TUPLE_FIELD",
        "fn f(p: (u64, (u64, u64))) -> u64 { p._0 + p._1._0 }",
        "fn f(p: (u64, (u64, u64))) -> u64 { p.0 + p.1.0 }",
    ),
    (
        "SYNTAX_TUPLE_TYPE",
        "fn f(p: Vec<Tuple2<u64, Tuple3<u64, str, bool>>>) {}",
        "fn f(p: Vec<(u64, (u64, str, bool))>) {}",
    ),
    (
        "SYNTAX_TUPLE_TYPE",
        "fn f() { let v = Vec<Tuple2<u64, Tuple2<u64, u64>>>.with_capacity(1); }",
        "fn f() { let v = Vec<(u64, (u64, u64))>.with_capacity(1); }",
    ),
    (
        "SYNTAX_TUPLE_VALUE",
        "fn f(a: u64) -> (u64, (u64, str)) { new Tuple2 { _0: a, _1: new Tuple2 { _0: 1, _1: \"x\", } } }",
        "fn f(a: u64) -> (u64, (u64, str)) { (a, (1, \"x\")) }",
    ),
    (
        "SYNTAX_TYPE_PARENS",
        "type N = (u64); fn f(a: ((str))) { let x: (u64) = 1; }",
        "type N = u64; fn f(a: str) { let x: u64 = 1; }",
    ),
    (
        "SYNTAX_UNIT_RETURN",
        "fn f(g: fn(u64) -> unit) -> () {} fn h() -> unit /* why */ {}",
        "fn f(g: fn(u64)) {} fn h() /* why */ {}",
    ),
    (
        "SYNTAX_UNIT_RETURN",
        "trait T { fn go(self) -> (); } effect E { fn out(x: u64) -> unit; } extern fn c(x: u64) -> ();",
        "trait T { fn go(self); } effect E { fn out(x: u64); } extern fn c(x: u64);",
    ),
    (
        "SYNTAX_UNIT_VARIANT",
        "enum E { A, B } fn f() -> E { match new E.A {} { E.A => new E.B {}, E.B => E.A } }",
        "enum E { A, B } fn f() -> E { match E.A { E.A => E.B, E.B => E.A } }",
    ),
    (
        "SYNTAX_UNIT_VARIANT",
        "enum Opt<T> { No, Yes { x: T } } fn f() -> Opt<u64> { new Opt<u64>.No { } }",
        "enum Opt<T> { No, Yes { x: T } } fn f() -> Opt<u64> { Opt<u64>.No }",
    ),
    ("SYNTAX_MODULE_SEMICOLON", "fn f() {}", "fn f() {}"),
];

/// The same for rules whose new spelling has another tree. These programs have to pass the checker.
const CHECKED: [(&str, &str, &str); 28] = [
    (
        "SYNTAX_BOOL_COMPARE",
        "fn f(a: bool, n: u64) -> bool { a == true && n > 1 && (n < 9) == false && a != false }",
        "fn f(a: bool, n: u64) -> bool { a && n > 1 && !(n < 9) && a }",
    ),
    (
        "SYNTAX_BOOL_MATCH",
        "fn f(n: u64) -> u64 { match n > 1 { true => n, false => 2, } }",
        "fn f(n: u64) -> u64 { if n > 1 { n } else { 2 } }",
    ),
    (
        "SYNTAX_BOOL_MATCH",
        "fn f(n: u64) -> u64 { match n > 1 { false => 2, _ => n } }",
        "fn f(n: u64) -> u64 { if !(n > 1) { 2 } else { n } }",
    ),
    (
        "SYNTAX_COMPOUND_ASSIGN",
        "fn f(mut v: Vec<u64>, k: u64) -> u64 { let mut n = k; n = n + g(k); n = n << 2; n = n - (k - 1); v[k] = v[k] *% n; n }\nfn g(k: u64) -> u64 { k }",
        "fn f(mut v: Vec<u64>, k: u64) -> u64 { let mut n = k; n += g(k); n <<= 2; n -= (k - 1); v[k] *%= n; n }\nfn g(k: u64) -> u64 { k }",
    ),
    (
        "SYNTAX_BYTES",
        "struct B { x: u64 } impl B { fn bytes(self) -> u64 { self.x } } fn f(v: Vec<u8>, w: Vec<str>, b: B) -> u64 { v.bytes() + w.bytes() + b.bytes() }",
        "struct B { x: u64 } impl B { fn bytes(self) -> u64 { self.x } } fn f(v: Vec<u8>, w: Vec<str>, b: B) -> u64 { v.byte_size() + w.byte_size() + b.bytes() }",
    ),
    (
        "SYNTAX_CHANNEL_SIZE",
        "fn f(n: u64) -> u64 uses { Task } { let c = Channel<str>.new(n * 2); let d: Channel<u64> = Channel.new(4,); c.len() + d.len() }",
        "fn f(n: u64) -> u64 uses { Task } { let c = Channel<str>.new(); let d: Channel<u64> = Channel.new(); c.len() + d.len() }",
    ),
    (
        "SYNTAX_CLOCK_NAME",
        "fn f() -> u64 uses { Clock } { Clock.now() + Clock.now_ms() + Clock.now_ns() + Clock.elapsed_us() }",
        "fn f() -> u64 uses { Clock } { Clock.unix_seconds() + Clock.monotonic_ms() + Clock.monotonic_ns() + Clock.monotonic_us() }",
    ),
    (
        "SYNTAX_FIND_OPT",
        "fn f(v: Vec<str>) -> u64 { v.find_opt(|s| s == \"a\").unwrap_or(\"\").len() + (0..5).map(|x| x * 2).find_opt(|x| x > 3).unwrap_or(0) }",
        "fn f(v: Vec<str>) -> u64 { v.find(|s| s == \"a\").unwrap_or(\"\").len() + (0..5).map(|x| x * 2).find(|x| x > 3).unwrap_or(0) }",
    ),
    (
        "SYNTAX_GET_OPT",
        "struct S { v: Vec<str> } fn f(s: S, m: Map<u64, bool>) -> bool { s.v.get_opt(0 + 1).is_some() && m.get_opt(2).unwrap_or(false) }",
        "struct S { v: Vec<str> } fn f(s: S, m: Map<u64, bool>) -> bool { s.v.get(0 + 1).is_some() && m.get(2).unwrap_or(false) }",
    ),
    (
        "SYNTAX_INDEX_SET",
        "fn f(mut v: Vec<u64>, mut m: Map<str, u64>) { v.set(0, g()); m.set(\"a\", 1 + 2); }\nfn g() -> u64 { 1 }",
        "fn f(mut v: Vec<u64>, mut m: Map<str, u64>) { v[0] = g(); m[\"a\"] = 1 + 2; }\nfn g() -> u64 { 1 }",
    ),
    (
        "SYNTAX_LIST_NEW",
        "fn f() { let a = Vec<(u64, str)>.new(); let b = Vec.new_str(); let c: Vec<u8> = Vec.new_u8(); let d = Vec.new(); }",
        "fn f() { let a: Vec<(u64, str)> = []; let b: Vec<str> = []; let c: Vec<u8> = []; let d: Vec<u64> = []; }",
    ),
    (
        // A first `push` decides the type.
        "SYNTAX_LIST_NEW",
        "fn f(x: i64) { let mut a = Vec.new(); a.push(x); }",
        "fn f(x: i64) { let mut a: Vec<i64> = []; a.push(x); }",
    ),
    (
        "SYNTAX_LIST_TYPE",
        "fn f() { let a = Vec.zeroed_u8(4); let b = Vec.with_capacity_str(4); }",
        "fn f() { let a = Vec<u8>.zeroed(4); let b = Vec<str>.with_capacity(4); }",
    ),
    (
        "SYNTAX_MAP_NEW",
        "fn f() { let a = Map.new(); let b = Map.with_capacity_str(3); let c = StrMap.new(); let d: Map<u64, str> = Map.new(); let e: Map<u64, Vec<u64>> = Map.new(); }",
        "fn f() { let a = Map<u64, u64>.new(); let b = Map<str, u64>.with_capacity(3); let c = Map<str, u64>.new(); let d: Map<u64, str> = Map<u64, str>.new(); let e: Map<u64, Vec<u64>> = Map<u64, Vec<u64>>.new(); }",
    ),
    (
        "SYNTAX_OPTION_PATTERN",
        "fn f(o: Option<str>) -> u64 { match o { Option<str>.Some as s => s.value.len(), Option<str>.None => 0 } }",
        "fn f(o: Option<str>) -> u64 { match o { Some(s) => s.len(), None => 0 } }",
    ),
    (
        "SYNTAX_OPTION_PATTERN",
        "fn f(o: Result<u64, str>) -> u64 { match o { Result<u64, str>.Ok => 1, Result<u64, str>.Err(e) => e.len() } }",
        "fn f(o: Result<u64, str>) -> u64 { match o { Ok(_) => 1, Err(e) => e.len() } }",
    ),
    (
        "SYNTAX_OPTION_VALUE",
        "fn f(x: u64) -> Option<u64> { let a = Option<str>.None; let b = new Result<u64, str>.Ok { value: x }; let c = new Option<i64>.Some { value: 0 }; let d = new Option<u64>.Some { value: 0 }; d }",
        "fn f(x: u64) -> Option<u64> { let a: Option<str> = None; let b: Result<u64, str> = Ok(x); let c: Option<i64> = Some(0); let d = Some(0); d }",
    ),
    (
        "SYNTAX_RANGE_PARENS",
        "fn f(n: u64) { for i in (0..n + 1) { g(i); } }\nfn g(i: u64) {}",
        "fn f(n: u64) { for i in 0..n + 1 { g(i); } }\nfn g(i: u64) {}",
    ),
    (
        "SYNTAX_TAIL_RETURN",
        "fn f(n: u64) -> u64 { if n > 1 { return 2; } return n; }\nfn g(n: u64) {\n    f(n);\n    return;\n}",
        "fn f(n: u64) -> u64 { if n > 1 { return 2; } n }\nfn g(n: u64) {\n    f(n);\n}",
    ),
    (
        "SYNTAX_TEXT_CONCAT",
        "fn f(a: str, n: u64) -> str { Str.concat(\"{\\\"\", Str.concat(a, \"\\n}\")) }",
        "fn f(a: str, n: u64) -> str { f\"{{\\\"{a}\\n}}\" }",
    ),
    (
        "SYNTAX_TEXT_CONCAT",
        "fn f(a: str) -> str { Str.concat(f\"{a}-\", g(\"x\")) }\nfn g(a: str) -> str { a }",
        "fn f(a: str) -> str { f\"{a}-{g(\\\"x\\\")}\" }\nfn g(a: str) -> str { a }",
    ),
    (
        "SYNTAX_TEXT_EQ",
        "fn f(a: str, b: str) -> bool { let c = Str.eq(a, b); c && !Str.eq(a, \"x\") && Str.eq(a, b) == c }",
        "fn f(a: str, b: str) -> bool { let c = a == b; c && a != \"x\" && (a == b) == c }",
    ),
    (
        "SYNTAX_TEXT_METHOD",
        "fn f(a: str, p: Vec<str>) -> u64 { Str.len(Str.trim(a)) + Str.byte_at(a, 1) + Str.to_u64(Str.join(p, \",\")) + Str.parse_u64_at(a, 2) }",
        "fn f(a: str, p: Vec<str>) -> u64 { a.trim_ascii().len() + a.byte_at_or(1, 0) + p.join(\",\").parse_u64().unwrap_or(0) + a.parse_u64_at(2).unwrap_or(0) }",
    ),
    (
        "SYNTAX_TEXT_METHOD",
        "fn f(a: str) -> str { Str.replace(Str.to_upper(a), \"A\", Str.slice(a, 0, 1)) }",
        "fn f(a: str) -> str { a.to_ascii_uppercase().replace(\"A\", a.slice(0, 1)) }",
    ),
    (
        "SYNTAX_TEXT_RANGE",
        "fn f(a: str, t: str, i: u64, n: u64) -> bool { Str.eq_slice(a, 2, 3, \"abc\") && Str.eq_slice(a, 0, n, t) && Str.eq_slice(a, i, n - 1, t) }",
        "fn f(a: str, t: str, i: u64, n: u64) -> bool { a.slice_eq(2, 5, \"abc\") && a.slice_eq(0, n, t) && a.slice_eq(i, i +% (n - 1), t) }",
    ),
    (
        "SYNTAX_TEXT_RANGE",
        "fn f(a: str, i: u64, n: u64) -> bool { Str.slice_eq(a, i, n, 0, n) }",
        "fn f(a: str, i: u64, n: u64) -> bool { a.slices_eq(i, i +% n, 0, n) }",
    ),
    (
        "SYNTAX_UNIT_VALUE",
        "fn f() { () }\nfn g() {\n    f();\n    ()\n}",
        "fn f() {}\nfn g() {\n    f();\n}",
    ),
    (
        "SYNTAX_VIEW",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { r == v.view().len() } { v.len() }",
        "fn f(v: Vec<u64>) -> u64 ensures |r| { r == v.len() } { v.len() }",
    ),
];

#[test]
fn each_rule_gives_the_new_spelling() {
    let mut codes = BTreeSet::new();
    for (code, old, new) in RULES.into_iter().chain(CHECKED) {
        codes.insert(code);
        let semi = if code == "SYNTAX_MODULE_SEMICOLON" {
            ";"
        } else {
            ""
        };
        for line in ["\n", "\r\n"] {
            let old = format!("// 坐标\nmodule app{semi}\n{old}\n").replace('\n', line);
            let new = format!("// 坐标\nmodule app\n{new}\n").replace('\n', line);
            let fixed = respell(&old).unwrap_or_else(|e| panic!("{old}: {e:?}"));
            assert_eq!(fixed.text, new);
            assert_eq!(fixed.applied.keys().collect::<Vec<_>>(), [&code], "{old}");
            assert!(fixed.left.is_empty(), "{old}: {:?}", fixed.left);
            let again = respell(&new).unwrap();
            assert!(again.applied.is_empty(), "{new}: {:?}", again.applied);
        }
    }
    // Its new spelling has a result of another type.
    codes.insert("SYNTAX_TEXT_FIND_BYTE");
    let known = diagnostics::catalog().map(|e| e.id);
    let known: BTreeSet<_> = known.filter(|id| id.starts_with("SYNTAX_")).collect();
    assert_eq!(codes, known, "`axiom explain` has to know each rule");
}

#[test]
fn what_only_looks_like_an_old_spelling_stays() {
    for source in [
        // The `;` decides whether the `if` is the value of the function, or what follows it.
        "fn f(a: bool) { if a { 1 } else { 2 }; }",
        "fn f(a: bool) -> u64 { if a { 1 } else { 2 }; (3) }",
        "fn f(a: bool) -> u64 { if a { 1 } else { 2 }; -3 }",
        "struct P { x: u64, y: u64 } fn f(x: u64, y: u64) -> P { new P { x: y, y: x } }",
        "struct P { x: u64 } fn f(x: u64) -> P { new P { x: (x) } }",
        // The fields run in this order.
        "fn f() -> (u64, u64) { new Tuple2 { _1: g(), _0: h() } }",
        // The type would be lost.
        "fn f() -> (u64, u64) { new Tuple2<u64, u64> { _0: 1, _1: 2 } }",
        "struct E {} fn f() -> E { new E {} }",
        "fn f() -> str { \"Range.new(0, 1) 0X1F ._0\" } // -> () Range.new(0, 1)",
        "fn f() -> f64 { 0.5 + 0.0 }",
    ] {
        let source = format!("module app\n{source}\n");
        let fixed = respell(&source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(fixed.text, source);
        assert!(fixed.left.is_empty(), "{source}: {:?}", fixed.left);
    }
}

/// Each of these would do something else with the new spelling, or its type is not known.
#[test]
fn a_change_that_is_not_safe_is_listed_and_stays() {
    for (code, source) in [
        // Two calls in another order.
        (
            "SYNTAX_INDEX_SET",
            "fn f(mut v: Vec<u64>) { v.set(g(), g()); } fn g() -> u64 { 0 }",
        ),
        // `end - a` stops the program if `end` is less.
        (
            "SYNTAX_TEXT_RANGE",
            "fn f(s: str, a: u64, end: u64) -> bool { Str.eq_slice(s, a, end - a, \"x\") }",
        ),
        // A mistake stays one.
        (
            "SYNTAX_MAP_NEW",
            "fn f() { let m: Map<str, u64> = Map.new(); }",
        ),
        (
            "SYNTAX_TEXT_FIND_BYTE",
            "fn f(s: str) -> i64 { Str.find_byte(s, 9, 0) }",
        ),
        (
            "SYNTAX_TEXT_CONCAT",
            "fn f() -> str { Str.concat(\"a\", \"b\") }",
        ),
        // The arm uses the whole variant.
        (
            "SYNTAX_OPTION_PATTERN",
            "fn f(o: Option<u64>) -> Option<u64> { match o { Option<u64>.Some as s => s, None => o } }",
        ),
        (
            "SYNTAX_GET_OPT",
            "fn f() -> u64 { let v = unknown(); v.get_opt(1) }",
        ),
        // The argument does something, which the tool cannot leave out.
        (
            "SYNTAX_CHANNEL_SIZE",
            "fn f() -> u64 uses { Task } { Channel<u64>.new(size()).len() }\nfn size() -> u64 { 3 }",
        ),
    ] {
        let source = format!("module app\n{source}\n");
        let fixed = respell(&source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(fixed.text, source);
        let left: Vec<_> = fixed
            .left
            .iter()
            .map(|s| (s.code, s.fix.is_none()))
            .collect();
        assert_eq!(left, [(code, true)], "{source}");
    }
}

#[test]
fn a_method_of_the_program_is_no_old_spelling() {
    let source = "module app\nstruct Box { x: u64 }\nimpl Box { fn get(self, i: u64) -> u64 { self.x + i } fn set(mut self, i: u64, x: u64) { self.x = x; } }\nfn f(mut b: Box, v: Vec<u64>) -> u64 { b.set(0, 1); let s = \"v.get(0)\"; b.get(0) + v[0] }\n";
    let fixed = respell(source).unwrap();
    assert_eq!((fixed.text.as_str(), fixed.left.len()), (source, 0));
}

#[test]
fn a_type_from_another_file_counts() {
    let root = temp_folder();
    let lib = "module lib\npub fn names() -> Vec<str> { [\"a\"] }\n";
    let app = "module app\nimport lib;\nfn main() -> u64 { let v = lib::names(); v.get_opt(0).unwrap_or(\"\").len() }\n";
    support::write_files(&root, &[("lib.ax", lib), ("app.ax", app)]);
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["fix", "app.ax", "--syntax", "--write"]);
    let (status, out, err) = support::process::run(command, &root);
    assert!(status.success(), "{out}{err}");
    let text = fs::read_to_string(root.join("app.ax")).unwrap();
    assert_eq!(text, app.replace("get_opt", "get"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn code_blocks_in_markdown_change() {
    let old = "Use `v.get_opt(i)`.\n\n```axiom\nfn f(v: Vec<u64>) -> bool { v.get_opt(0).is_some() }\n```\n\n```sh\nfn f() -> () {}\n```\n\n```axiom\nv.get_opt(0)\n```\n";
    let fixed = respell_markdown(old);
    assert_eq!(fixed.text, old.replacen("{ v.get_opt(0)", "{ v.get(0)", 1));
    let unread: Vec<_> = fixed.unread.iter().map(|e| e.span.line).collect();
    assert_eq!(unread, [12]);
}

#[test]
fn a_change_without_an_edit_is_listed() {
    let source = "module app\nfn f(a: u64) -> u64 requires { a > 1 } ensures |r| { r > 1 } requires { a < 9 } { a }\n";
    let fixed = respell(source).unwrap();
    assert_eq!(fixed.text, source);
    let [left] = fixed.left.as_slice() else {
        panic!("{:?}", fixed.left);
    };
    assert_eq!(left.code, "SYNTAX_REPEATED_CLAUSE");
    assert_eq!(&source[left.span.start..left.span.end], "requires");
}

#[test]
fn a_text_that_does_not_parse_is_repaired_or_refused() {
    let fixed = respell("module app\nstruct P { x: u64 }\nfn f(x: u64) -> P { P { x: x } }\n");
    let fixed = fixed.unwrap();
    assert!(fixed.text.contains("{ new P { x } }"), "{}", fixed.text);
    assert_eq!(fixed.applied["PARSE_ERROR"], 1);

    let error = respell("module app\nfn f() -> u64 { let }\n").unwrap_err();
    assert_eq!(error.span.line, 2);
}

#[test]
fn programs_in_rust_strings_change_and_the_rest_of_the_file_stays() {
    let old = r####"// "fn f() -> () {}" and 'x
const A: char = '"'; // it's
fn rust<'a>(x: &'a str) -> () {
    let plain = "fn f() -> () { g(\"a\\n\u{e9}\"); }\ntest early { \
        f(); }";
    let raw = r#"
        fn f(m: Map) -> str { f"{Range.new(0, 3).len()}" }
    "#;
    let quote = r"test early { f(); }";
    let template = format!("struct P {{ x: u64 }} fn f(x: {ty}) -> () {{ let p = new P {{ x: x }}; {body} }}");
    let positional = format!("fn f() -> u64 {{ {} + 0X1F }}", 1);
    let near = format!("fn f(a: ({ty})) {{ }}");
    let text = "the function f() -> () {}";
    let wrong = "fn f( -> () {}";
    let python = "import os";
}
"####;
    let new = r####"// "fn f() -> () {}" and 'x
const A: char = '"'; // it's
fn rust<'a>(x: &'a str) -> () {
    let plain = "fn f() { g(\"a\\n\u{e9}\"); }\ntest \"early\" { \
        f(); }";
    let raw = r#"
        fn f(m: Map<u64, u64>) -> str { f"{(0..3).len()}" }
    "#;
    let quote = r"test early { f(); }";
    let template = format!("struct P {{ x: u64 }} fn f(x: {ty}) {{ let p = new P {{ x }}; {body} }}");
    let positional = format!("fn f() -> u64 {{ {} + 0x1F }}", 1);
    let near = format!("fn f(a: ({ty})) {{ }}");
    let text = "the function f() -> () {}";
    let wrong = "fn f( -> () {}";
    let python = "import os";
}
"####;
    let fixed = respell_rust(old);
    assert_eq!(fixed.text, new);
    let left: Vec<_> = fixed.left.iter().map(|s| (s.code, s.span.line)).collect();
    // `r"` has no place for a quote, and `{ty}` can be a tuple without its parentheses.
    assert_eq!(left, [("SYNTAX_TEST_NAME", 9), ("SYNTAX_TYPE_PARENS", 12)]);
    let unread: Vec<_> = fixed.unread.iter().map(|e| e.span.line).collect();
    assert_eq!(unread, [14]);
    assert!(respell_rust(new).applied.is_empty());
}

#[test]
fn programs_in_here_documents_change() {
    let old = "# cat <<'AX'\ncat > a.ax <<'AX'\nmodule a;\nfn f() -> () {}\nAX\n\
        cat > b.ax <<AX\nmodule $1;\n$2\nAX\n\
        cat > c.ax <<AX\nmodule c\nfn f(m: Map) -> $1 { ${2:-g(1)} }\ntest early { let s = \"\\$1\"; }\nAX\n\
        python3 - <<'PY'\nimport os\nPY\necho 'fn f() -> () {}'\n";
    let fixed = respell_shell(old);
    let new = old
        .replacen("module a;\nfn f() -> ()", "module a\nfn f()", 1)
        .replacen("Map)", "Map<u64, u64>)", 1)
        .replacen("test early", "test \"early\"", 1);
    assert_eq!(fixed.text, new);
    let unread: Vec<_> = fixed.unread.iter().map(|e| e.span.line).collect();
    assert_eq!(unread, [8]);
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if [".ax", ".ax.in"]
            .iter()
            .any(|end| path.to_str().unwrap().ends_with(end))
        {
            found.push(path);
        }
    }
}

#[test]
fn every_program_of_the_repository_has_new_spellings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for folder in ["examples", "packages", "bench", "bootstrap", "src", "tests"] {
        sources(&root.join(folder), &mut files);
    }
    assert!(files.len() > 100);
    let mut templates = 0;
    for path in files {
        let source = fs::read_to_string(&path).unwrap();
        let is_template = path.extension().is_some_and(|e| e == "in");
        templates += usize::from(is_template);
        // Some examples show a mistake.
        if is_template || parse_module(&source).is_ok() {
            let fixed = respell(&source).unwrap();
            assert!(
                fixed.applied.is_empty(),
                "{}: {:?}",
                path.display(),
                fixed.applied
            );
        }
    }
    assert!(templates > 0);
}

const OLD: &str = "module app;\nfn f(m: Map) -> () {} // keep\nfn main() -> u64 { 7 }\n";
const NEW: &str = "module app\nfn f(m: Map<u64, u64>) {} // keep\nfn main() -> u64 { 7 }\n";

/// The report of `axiom check --json`.
fn check(source: &str, status: i32) -> Value {
    let (out, _) = support::cli(source, &["check", "--json"], status);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn an_old_spelling_is_an_error_whose_fix_applies() {
    let mut text = OLD.to_string();
    for (code, place) in [
        ("SYNTAX_MODULE_SEMICOLON", (1, 11)),
        ("SYNTAX_MAP_TYPE", (2, 12)),
        ("SYNTAX_UNIT_RETURN", (2, 23)),
    ] {
        let report = check(&text, 1);
        let [error] = report["tier0_diagnostics"].as_array().unwrap().as_slice() else {
            panic!("{report}");
        };
        assert_eq!(error["severity"], "ERROR");
        assert_eq!(
            (&error["code"], &error["file"]),
            (&code.into(), &"main.ax".into())
        );
        assert_eq!(
            (&error["line"], &error["col"]),
            (&place.0.into(), &place.1.into())
        );
        let fix = &error["quick_fix"];
        let at = |key: &str| fix["span"][key].as_u64().unwrap() as usize;
        text.replace_range(at("start")..at("end"), fix["replacement"].as_str().unwrap());
    }
    assert_eq!(text, NEW);
    let report = check(NEW, 0);
    assert!(report.get("syntax_warnings").is_none(), "{report}");

    for command in [&["run"][..], &["build"], &["test"]] {
        let (out, err) = support::cli(OLD, command, 1);
        let text = format!("{out}{err}");
        assert!(
            text.contains("SYNTAX_MODULE_SEMICOLON"),
            "{command:?}: {text}"
        );
        assert!(text.contains(", and 2 more"), "{command:?}: {text}");
    }
}

/// The type decides what an old spelling means.
#[test]
fn an_error_can_need_the_type_of_a_value() {
    for (code, source) in [
        (
            "SYNTAX_GET_OPT",
            "fn main() -> bool { let v = [7]; v.get_opt(0).is_some() }",
        ),
        (
            "SYNTAX_GET_OPT",
            "fn main() -> bool { let m = Map<u64, u64>.new(); m.get_opt(1).is_some() }",
        ),
        (
            "SYNTAX_TEXT_EQ",
            "fn main() -> bool { Str.eq(\"a\", \"b\") }",
        ),
    ] {
        let report = check(&format!("module app\n{source}\n"), 1);
        assert_eq!(report["tier0_diagnostics"][0]["code"], code, "{report}");
    }
}

#[test]
fn an_old_spelling_without_a_fix_is_a_warning() {
    let source = "module app\nstruct P { x: u64 }\nfn f() -> str { Str.concat(\"a\", \"b\") }\nfn main() -> i64 { Str.find_byte(\"a\", 97, 0) }\n";
    let report = check(source, 0);
    let warnings = report["syntax_warnings"].as_array().unwrap();
    let codes: Vec<_> = warnings.iter().map(|w| &w["code"]).collect();
    assert_eq!(codes, ["SYNTAX_TEXT_CONCAT", "SYNTAX_TEXT_FIND_BYTE"]);
    assert!(warnings.iter().all(|w| w.get("quick_fix").is_none()));
    let (out, _) = support::cli(source, &["check"], 0);
    assert!(out.contains("[SYNTAX_TEXT_CONCAT] main.ax:3:"), "{out}");
}

/// `v[0] = true` is an error, so the tool leaves this `set`, and the loader has to take it.
#[test]
fn an_old_spelling_that_the_tool_leaves_is_a_warning() {
    let main = "fn main() -> u64 { let mut v = [5]; v.set(0, true); v[0] }";
    let report = check(&format!("module app\n{main}\n"), 0);
    let warnings = report["syntax_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{report}");
    assert_eq!(warnings[0]["code"], "SYNTAX_INDEX_SET");
    assert!(warnings[0].get("quick_fix").is_none(), "{report}");

    let both = main.replace("v[0] }", "v.get_opt(0).unwrap_or(0) }");
    let report = check(&format!("module app\n{both}\n"), 1);
    assert_eq!(report["tier0_diagnostics"][0]["code"], "SYNTAX_GET_OPT");
}

#[test]
fn a_folder_changes_only_with_write_and_lists_what_it_cannot_read() {
    let root = temp_folder();
    support::write_files(&root, &[("a.ax", OLD), ("sub/b.ax.in", OLD), ("c.ax", NEW)]);
    let fix = |flags: &[&str]| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
        command.args(["fix", ".", "--syntax"]).args(flags);
        let (status, out, err) = support::process::run(command, &root);
        (status.code(), format!("{out}{err}"))
    };
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let (code, out) = fix(&[]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("6 edit(s) in 2 of 3 file(s)"), "{out}");
    assert_eq!(read("a.ax"), OLD);

    support::write_files(&root, &[("bad.ax", "module bad\nfn f( {}\n")]);
    let (code, out) = fix(&["--write"]);
    assert_eq!(code, Some(2), "{out}");
    assert!(out.contains("bad.ax:2:"), "{out}");
    assert_eq!([read("a.ax"), read("sub/b.ax.in"), read("c.ax")], [NEW; 3]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_text_that_only_the_fix_makes_parse_is_written() {
    let root = temp_folder();
    let file = root.join("a.ax");
    fs::write(
        &file,
        "module a\nstruct P { x: u64 }\nfn f(x: u64) -> P { P { x } }\n",
    )
    .unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(["fix", "a.ax", "--syntax", "--write"]);
    let (status, out, err) = support::process::run(command, &root);
    assert!(status.success(), "{out}{err}");
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("{ new P { x } }")
    );
    fs::remove_dir_all(root).unwrap();
}
