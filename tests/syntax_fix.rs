use crate::support;
use crate::temp::temp_folder;

use axiom::ai::syntax_fix::{respell, respell_rust, respell_shell};
use axiom::doc::diagnostics;
use axiom::fmt::same_program;
use axiom::parser::parse_module;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The code of a rule, an old spelling and the new one.
const RULES: [(&str, &str, &str); 24] = [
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
        "fn f() { let v = Vec<Tuple2<u64, Tuple2<u64, u64>>>.new(); }",
        "fn f() { let v = Vec<(u64, (u64, u64))>.new(); }",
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
        "fn f() -> Option<u64> { new Option<u64>.None { } }",
        "fn f() -> Option<u64> { Option<u64>.None }",
    ),
    ("SYNTAX_MODULE_SEMICOLON", "fn f() {}", "fn f() {}"),
];

#[test]
fn each_rule_gives_the_new_spelling_of_the_same_program() {
    let mut codes = BTreeSet::new();
    for (code, old, new) in RULES {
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
        // The type may come from a later use.
        "fn f() { let m: Map<str, u64> = Map.new(); }",
    ] {
        let source = format!("module app\n{source}\n");
        let fixed = respell(&source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(fixed.text, source);
        assert!(fixed.left.is_empty(), "{source}: {:?}", fixed.left);
    }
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
        } else if path.extension().is_some_and(|e| e == "ax") {
            found.push(path);
        }
    }
}

#[test]
fn every_program_of_the_repository_stays_the_same() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for folder in ["examples", "bench", "bootstrap", "src/stdlib", "tests"] {
        sources(&root.join(folder), &mut files);
    }
    assert!(files.len() > 100);
    for path in files {
        let source = fs::read_to_string(&path).unwrap();
        // Some examples show a mistake.
        let Ok(before) = parse_module(&source) else {
            continue;
        };
        let fixed = respell(&source).unwrap();
        let after = parse_module(&fixed.text).unwrap();
        assert!(same_program(&before, &after), "{}", path.display());
        assert!(
            fixed.left.iter().all(|s| s.fix.is_none()),
            "{}: {:?}",
            path.display(),
            fixed.left
        );
    }
}

const OLD: &str = "module app;\nfn f(m: Map) -> () {} // keep\nfn main() -> u64 { 7 }\n";
const NEW: &str = "module app\nfn f(m: Map<u64, u64>) {} // keep\nfn main() -> u64 { 7 }\n";

#[test]
fn check_warns_and_its_fixes_apply() {
    let (out, _) = support::cli(OLD, &["check", "--json"], 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["tier0_diagnostics"].as_array().unwrap().len(), 0);
    let warnings = report["syntax_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 3, "{report}");
    let mut fixed = OLD.to_string();
    for warning in warnings.iter().rev() {
        assert_eq!(warning["severity"], "WARNING");
        assert_eq!(warning["file"], "main.ax");
        let fix = &warning["quick_fix"];
        let place = |key: &str| fix["span"][key].as_u64().unwrap() as usize;
        fixed.replace_range(
            place("start")..place("end"),
            fix["replacement"].as_str().unwrap(),
        );
    }
    assert_eq!(fixed, NEW);

    let (out, _) = support::cli(OLD, &["check"], 0);
    assert!(out.contains("[SYNTAX_MAP_TYPE] main.ax:2:12:"), "{out}");
    let (out, _) = support::cli(NEW, &["check", "--json"], 0);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert!(report.get("syntax_warnings").is_none(), "{report}");
}

#[test]
fn a_folder_changes_only_with_write_and_lists_what_it_cannot_read() {
    let root = temp_folder();
    support::write_files(&root, &[("a.ax", OLD), ("sub/b.ax", OLD), ("c.ax", NEW)]);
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
    assert_eq!([read("a.ax"), read("sub/b.ax"), read("c.ax")], [NEW; 3]);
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
