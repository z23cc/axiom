use crate::engines;
use crate::support;

use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault, Value};
use engines::{ALL, no_check, runs};
use std::process::Command;

const SOURCE: &str = r#"pure module string_checks
type Name = str;
struct Label { text: str }

fn join(prefix: str) -> Name { f"{prefix}iom" }

fn main() -> u64 {
    if !("abc" == "abc") || "abc" != "abc" { return 1; }
    if "abc" == "abd" || !("abc" != "abd") { return 2; }
    if !("" == "") || "" != "" || "" == "a" || !("a" != "") { return 3; }
    let escaped = "a\n\"\\";
    if escaped != Str.concat("a\n", "\"\\") || escaped == "a\\n\"\\" { return 4; }

    // Equal contents built with different splits must compare equal across allocations.
    let s: Name = join("ax");
    let other = f"axi{\"om\"}";
    if !(s == other) || s != other || s != "axiom" { return 5; }
    if s == f"ax{\"ion\"}" || !(s != "ax") { return 6; }
    if s.len() != 5 || escaped.len() != 4 || "".len() != 0 || "ax".len() != 2 { return 7; }
    let label = new Label { text: other };
    if label.text.len() != 5 || label.text != join("ax") { return 8; }
    if join("a").len() != 4 || f"{label.text}!".len() != 6 { return 9; }
    42
}
"#;

#[test]
fn pure_module() {
    support::cli(SOURCE, &["check"], 0);
}

#[test]
fn interpreter() {
    let module = parse_module(SOURCE).unwrap();
    let mut vm = Interpreter::new(&module, 1);
    assert_eq!(vm.call_fn("main", &mut []).unwrap(), Value::U64(42));
}

#[test]
fn string_contracts() {
    let source = r#"pure module string_contracts
fn checked(s: str) -> str
    requires { s != "", s.len() == 2 }
    ensures |r| { r.len() == 3, r == "ax!" }
{ f"{s}!" }
"#;
    // String contracts are checked at runtime when SMT cannot translate them.
    let report = axiom::acp::analyze_source(source).unwrap();
    assert!(!report.tier0.has_errors(), "{:?}", report.tier0.diagnostics);
    let module = parse_module(source).unwrap();
    let check =
        |s: &str| Interpreter::new(&module, 1).call_fn("checked", &mut [Value::Str(s.into())]);
    assert_eq!(check("ax").unwrap(), Value::Str("ax!".into()));
    assert!(matches!(check("a"), Err(RuntimeFault::RequiresViolated(_))));
    assert!(matches!(check("ab"), Err(RuntimeFault::EnsuresViolated(_))));
}

#[test]
fn invalid_string_operations() {
    for (expr, code, message) in [
        (
            "s.len(1)",
            "ARG_COUNT_MISMATCH",
            "str.len expects () but got 1",
        ),
        (
            "s.missing()",
            "UNKNOWN_METHOD",
            "str has no method 'missing'",
        ),
        (
            "s == 1",
            "TYPE_MISMATCH",
            "string comparison requires two strings",
        ),
        (
            "1 != s",
            "TYPE_MISMATCH",
            "string comparison requires two strings",
        ),
    ] {
        let source = format!("module invalid\nfn f(s: str) -> u64 {{ let x = {expr}; 0 }}");
        let (out, _) = support::cli(&source, &["check"], 2);
        assert!(
            out.contains(&format!("[{code}]")) && out.contains(message),
            "{expr}: {out}"
        );
    }
}

/// Pushes `part` to a buffer that has the text "ab". `main` returns 42 if the text is then `text`.
fn pushes(part: &str, text: &str) -> String {
    format!(
        r#"module pushes
fn text(sb: StrBuf) -> str {{ sb.as_str() }}
fn grow(mut sb: StrBuf) -> u64 {{ sb.push_str("xy"); sb.len() }}
fn main() -> u64 {{
    let name = "ax";
    let u = 7;
    let i: i64 = -3;
    let x = 1.5;
    let b = true;
    let mut sb = StrBuf.new();
    sb.push_str("ab");
    sb.push_str(f"{part}");
    if sb.as_str() == "{text}" {{ 42 }} else {{ 100 + sb.len() }}
}}"#
    )
}

#[test]
fn push_str_evaluates_every_part_before_it_appends() {
    for (part, text) in [
        ("<{sb.len()}>", "ab<2>"),
        ("{sb.as_str()}-{sb.as_str()}", "abab-ab"),
        ("<{text(sb)}>", "ab<ab>"),
        ("<{grow(mut sb)}>", "abxy<4>"),
    ] {
        engines::agree(&pushes(part, text), 42);
    }
    // Wasm has no f64.
    for (part, text) in [
        ("{name}|{u}|{i}|{x}|{b}", "abax|7|-3|1.5|true"),
        ("{u}|{i}|{x}|{b}|{name}", "ab7|-3|1.5|true|ax"),
    ] {
        engines::runs(&pushes(part, text), engines::ALL, "42");
    }
}

/// Runs `main.ax` and returns the exit code, stdout and stderr.
fn run(source: &str, args: &[&str]) -> (Option<i32>, String, String) {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("axiom-no-text-{}-{id}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.ax"), source).unwrap();
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&root)
        .env("TMPDIR", &root)
        .args([args[0], "main.ax"])
        .args(&args[1..])
        .stdout(fs::File::create(root.join("stdout")).unwrap())
        .stderr(fs::File::create(root.join("stderr")).unwrap())
        .status()
        .unwrap();
    let text = |name| String::from_utf8_lossy(&fs::read(root.join(name)).unwrap()).into_owned();
    let result = (status.code(), text("stdout"), text("stderr"));
    fs::remove_dir_all(root).unwrap();
    result
}

#[test]
fn only_numbers_bools_and_strings_have_a_text() {
    let program = |value: &str, print: &str| {
        format!(
            r#"module no_text
struct P {{ x: u64, y: u64 }}
enum Color {{ Red, Green }}
fn counts() -> Map<u64, u64> {{ let mut m = Map<u64, u64>.new(); m[1] = 2; m }}
fn main() -> u64 uses {{ Console }} {{
    Console.print("ran");
    let v = {value};
    {print}
    42
}}"#
        )
    };
    for value in [
        "new P { x: 5, y: 6 }",
        "(5, 6)",
        "Color.Green",
        "Some(7)",
        "[5, 6]",
        "counts()",
    ] {
        // Without the text, the program is good.
        engines::runs(&program(value, ""), engines::ALL, "42");
        for print in [
            "Console.print(v);",
            r#"Console.print(f"{v}");"#,
            r#"let mut sb = StrBuf.new(); sb.push_str(f"{v}"); Console.print(sb.as_str());"#,
        ] {
            let source = program(value, print);
            for args in engines::ALL {
                let (exit, out, err) = run(&source, args);
                let report = format!("{args:?}: {source}\n{exit:?}\nstdout: {out}\nstderr: {err}");
                assert!(!out.lines().any(|line| line == "ran"), "{report}");
                assert_eq!(exit, Some(2), "{report}");
                assert!((out + &err).contains("[NO_TEXT] 8:"), "{report}");
            }
        }
    }

    let scalars = r#"module scalars
type Count = u64;
type Delta = i64;
type Ratio = f64;
type Flag = bool;
type Name = str;
fn main() -> u64 uses { Console } {
    let c: Count = 7;
    let d: Delta = -3;
    let r: Ratio = 1.5;
    let f: Flag = true;
    let n: Name = "ax";
    Console.print(c, d, r, f, n);
    if f"{c} {d} {r} {f} {n}" == "7 -3 1.5 true ax" { 42 } else { 0 }
}"#;
    engines::runs(scalars, engines::ALL, "42");
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit() {
    let (out, _) = support::cli(SOURCE, &["run", "--jit"], 0);
    assert!(
        out.contains("JIT") && out.trim_end().ends_with("=> 42"),
        "{out}"
    );
}

#[test]
fn llvm() {
    let args = ["build", "--target", "native", "-o", "./program", "--run"];
    let (out, _) = support::cli(SOURCE, &args, 0);
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
}

#[test]
fn node_wasm() {
    let target =
        std::env::temp_dir().join(format!("ax-str-ergonomics-{}.wasm", std::process::id()));
    support::cli(
        SOURCE,
        &["build", "--target", "wasm", "-o", target.to_str().unwrap()],
        0,
    );
    let result = std::process::Command::new("node")
        .args([
            "-e",
            r#"
            const bytes = require('node:fs').readFileSync(process.argv[1]);
            const env = { rpc_call() {}, clock_now() {} };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), {env});
            const code = require('node:vm').runInNewContext(
                'instance.exports.main()', {instance}, {timeout: 5000}
            );
            require('node:assert/strict').equal(code, 42n);
        "#,
        ])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn an_offset_past_the_end_reads_nothing() {
    // The digits are next to `s` in memory. A read past its end finds them.
    let parse = r#"module parse
        fn main() -> u64 {
            let s = f"ab{\"7\"}";
            let digits = f"99999999{\"99999999\"}";
            let mut found = 0;
            for i in 3..200 { if s.parse_u64_at(i).unwrap_or(0) != 0 { found += 1; } }
            if s.parse_u64_at(18446744073709551615).unwrap_or(0) != 0 { found += 1; }
            if s.parse_u64_at(2).unwrap_or(0) == 7 && digits.len() == 16 { found } else { 1000 }
        }"#;
    runs(parse, ALL, "0");

    for (body, value) in [
        // `start + len` wraps to a small number.
        ("yes(s.slices_eq(big, big +% 3, big, big +% 3))", "0"),
        ("yes(s.slices_eq(0, 3, big, big +% 3))", "0"),
        ("yes(s.slices_eq(0, 3, 3, 6))", "1"),
        ("yes(s.slice_eq(big, big +% 3, \"abc\"))", "0"),
        ("yes(s.slice_eq(4, 7, \"bc\"))", "0"),
        ("yes(s.slice_eq(3, 6, \"abc\"))", "1"),
        ("Out.slice(s, 2, big); Out.len()", "4"),
        ("Out.slice(s, big, 2); Out.len()", "0"),
        ("Out.slice(s, 6, 1); Out.len()", "0"),
    ] {
        let source = format!(
            "module offsets
             fn yes(b: bool) -> u64 {{ if b {{ 1 }} else {{ 0 }} }}
             fn main() -> u64 uses {{ Out }} {{
                 let s = \"abcabc\";
                 let big = 18446744073709551615;
                 Out.reset();
                 {body}
             }}"
        );
        runs(&source, ALL, value);
    }
}

#[test]
fn a_buffer_snapshot_is_independent_of_its_buffer() {
    for (helper, body) in [
        // The buffers in `reuse` take the memory of the dropped one.
        (
            "fn text() -> str { let mut b = StrBuf.new(); b.push_str(\"kept\"); b.as_str() }",
            "let s = text(); reuse(); if s == \"kept\" { 42 } else { 0 }",
        ),
        (
            "fn text() -> str {
                 let mut b = StrBuf.new(); b.push_str(\"kept\"); b.as_str().replace(\"x\", \"q\")
             }",
            "let s = text(); reuse(); if s == \"kept\" { 42 } else { 0 }",
        ),
        (
            "",
            "let mut b = StrBuf.new();
             let mut all: Vec<str> = [];
             for i in 0..3 { b.clear(); b.push_str(\"n\"); b.push_u64(i); all.push(b.as_str()); }
             b.push_str(\"-tail\");
             if all[0] == \"n0\" && all[1] == \"n1\" && all[2] == \"n2\" { 42 } else { 0 }",
        ),
        // An append of the buffer to itself, which moves it several times.
        (
            "",
            "let mut b = StrBuf.new();
             b.push_str(\"0123456789\");
             for _i in 0..6 { b.push_str(b.as_str()); }
             let s = b.as_str();
             for i in 0..64 {
                 if s.slice(i * 10, i * 10 + 10) != \"0123456789\" { return i; }
             }
             if b.len() == 640 { 42 } else { 0 }",
        ),
    ] {
        let source = format!(
            "module snapshots
             {helper}
             fn reuse() {{ for _i in 0..50 {{ let mut b = StrBuf.new(); b.push_str(\"zzzz\"); }} }}
             fn main() -> u64 {{ {body} }}"
        );
        runs(&source, ALL, "42");
    }
}

#[test]
fn a_buffer_that_cannot_exist_ends_the_program() {
    for (capacity, fault) in [
        ("9223372036854775813", "StrBuf capacity overflow"),
        ("18446744073709551615", "StrBuf capacity overflow"),
        // The size is possible, but no host can allocate it.
        ("288230376151711744", "Vec allocation failed"),
    ] {
        let source = format!(
            "module capacity
             fn main() -> u64 {{
                 let mut b = StrBuf.with_capacity({capacity}); b.push_str(\"x\"); b.len()
             }}"
        );
        for args in ALL {
            let exit = if args[0] == "run" { 1 } else { 102 };
            let (out, err) = support::cli(&source, args, exit);
            assert!(
                format!("{out}{err}").contains(fault),
                "{args:?} {capacity}: {out}{err}"
            );
        }
    }
}

#[test]
fn to_u64_reads_only_a_whole_number() {
    // Each text that has the right value sets one bit.
    let source = r#"module whole
        fn main() -> u64 {
            let mut bits = 0;
            if "-5".parse_u64().unwrap_or(0) == 0 { bits += 1; }
            if "12abc".parse_u64().unwrap_or(0) == 0 { bits += 2; }
            if "99999999999999999999".parse_u64().unwrap_or(0) == 0 { bits += 4; }
            if "18446744073709551616".parse_u64().unwrap_or(0) == 0 { bits += 8; }
            if "18446744073709551615".parse_u64().unwrap_or(0) == 18446744073709551615 { bits += 16; }
            if "  +42  ".parse_u64().unwrap_or(0) == 42 { bits += 32; }
            bits
        }"#;
    runs(source, ALL, "63");
}

#[test]
fn a_missing_text_entry_is_the_empty_text() {
    for (key, set, get) in [("str", "\"k\"", "\"none\""), ("u64", "1", "9")] {
        let source = format!(
            "module missing
             fn main() -> u64 uses {{ Console }} {{
                 let mut m = Map<{key}, str>.new();
                 m[{set}] = \"v\";
                 let s = m.get_or({get}, \"\");
                 let mut counts = Map<str, u64>.new();
                 counts[s] = 7;
                 let mut bits = 0;
                 if s == \"\" {{ bits += 1; }}
                 if s.contains(\"\") {{ bits += 2; }}
                 if s.len() == 0 {{ bits += 4; }}
                 if counts.get_or(\"\", 0) == 7 && counts.get_or(s, 0) == 7 {{ bits += 8; }}
                 if m.get_or({set}, \"\") == \"v\" {{ bits += 16; }}
                 Console.print(\"bits\", bits);
                 Console.print(\"<\", s, \">\");
                 bits
             }}"
        );
        for args in ALL {
            let (out, _) = support::cli(&source, args, 0);
            assert!(out.contains("bits 31\n<  >\n"), "{args:?} {key}: {out}");
        }
    }
}

/// `of` makes a text of two bytes and `bytes` reads a text as digits in base 1000.
fn on_bytes(body: &str) -> String {
    format!(
        "module on_bytes
         fn of(a: u64, b: u64) -> str {{
             let mut t = StrBuf.new(); t.push_byte(a); t.push_byte(b); t.as_str()
         }}
         fn bytes(s: str) -> u64 {{
             let mut n = 0;
             for i in 0..s.len() {{ n = n * 1000 + s.byte_at_or(i, 0); }}
             n
         }}
         fn yes(b: bool) -> u64 {{ if b {{ 1 }} else {{ 0 }} }}
         fn main() -> u64 uses {{ Fs, Io }} {{ {body} }}"
    )
}

/// The value of `main` on each engine of `ALL`.
fn results(source: &str) -> Vec<String> {
    let result = |args: &&[&str]| {
        let (out, _) = support::cli(source, args, 0);
        out.trim_end().rsplit(' ').next().unwrap().to_string()
    };
    ALL.iter().map(result).collect()
}

#[test]
fn a_text_keeps_bytes_that_are_not_utf_8() {
    for (body, value) in [
        ("bytes(of(255, 128))", 255128),
        ("yes(of(195, 169) == \"é\")", 1),
        ("bytes(\"é\".slice(1, 2))", 169),
        (
            "yes(f\"{\\\"é\\\".slice(0, 1)}{\\\"é\\\".slice(1, 2)}\" == \"é\")",
            1,
        ),
        (
            "bytes(f\"{of(255, 128)}{\\\"é\\\".slice(0, 1)}\")",
            255128195,
        ),
        (
            "let mut t = StrBuf.new(); t.push_str(\"a\"); t.push_str(of(255, 128));
             bytes(t.as_str())",
            97255128,
        ),
        ("let s = of(255, 128); bytes(f\"<{s}>\")", 60255128062),
        ("bytes(\"aé\".replace(\"é\".slice(0, 1), \"x\"))", 97120169),
        ("bytes(of(255, 65).to_ascii_lowercase())", 255097),
        ("yes(\"é\".contains(\"é\".slice(1, 2)))", 1),
        (
            "let mut v: Vec<str> = [of(255, 1).slice(0, 1), of(128, 1).slice(0, 1)];
             v.sort(); bytes(v[0]) * 1000 + bytes(v[1])",
            128255,
        ),
    ] {
        engines::agree(&on_bytes(body), value);
    }
    for body in [
        "let s = sanitize(Fs.read_text(\"bytes.txt\").unwrap_or(\"\"));
         s.len() * 1000000 + s.byte_at_or(0, 0) * 1000 + s.byte_at_or(1, 0)",
        "bytes(Io.read_file(\"bytes.txt\").unwrap_or(\"\")) + 2000000",
    ] {
        let write = "Fs.write_text(\"bytes.txt\", of(255, 128));";
        runs(&on_bytes(&format!("{write} {body}")), ALL, "2255128");
    }
}

#[test]
fn a_missing_file_and_variable_are_none_and_an_empty_file_is_a_text() {
    let source = r#"module m
        fn of(path: str) -> u64 uses { Fs } {
            match Fs.read_text(path) { Some(text) => sanitize(text).len() + 1, None => 0 }
        }
        fn plain(path: str) -> u64 uses { Io } {
            match Io.read_file(path) { Some(text) => text.len() + 1, None => 0 }
        }
        fn main() -> u64 uses { Fs, Io } {
            let wrote = Fs.write_text("empty.txt", "") && Fs.write_text("two.txt", "ab");
            let files = of("empty.txt") * 100 + of("two.txt") * 10 + of("missing.txt") + of(".");
            let same = plain("empty.txt") == 1 && plain("two.txt") == 3
                && plain("missing.txt") == 0 && plain(".") == 0 && plain("two.txt/x") == 0;
            let past = Io.arg(Io.argc()).is_none() && Io.arg(4294967296).is_none()
                && Io.arg(U64.MAX).is_none();
            let path = Io.env("PATH").map(|text| text.len() > 0).unwrap_or(false);
            if wrote && path && same && past && Io.env("AXIOM_NOT_SET").is_none() { files } else { 0 }
        }"#;
    runs(source, ALL, "130");
    engines::no_check(
        "module m fn f() -> bool { Fs.read_text(\"x\").is_some() }",
        "UNDECLARED_EFFECT",
        "calling 'Fs.read_text' requires effect 'Fs'",
    );
    engines::no_check(
        "module m fn g(s: str) -> u64 { s.len() }
         fn f() -> u64 uses { Fs } { g(Fs.read_text(\"x\").unwrap_or(\"\")) }",
        "INFO_FLOW_TAINTED_SINK",
        "'s'",
    );
    // What the library uses gives a text without a taint.
    for call in [
        "Fs.__read_text(\"x\")",
        "Io.__env(\"x\")",
        "Io.__arg(0)",
        "Io.__read_file(\"x\")",
    ] {
        let source = format!("module m fn f() -> u64 uses {{ Fs, Io }} {{ {call}.len() }}");
        engines::no_check(&source, "UNKNOWN_METHOD", "has no method");
    }
    for contract in [
        "let a = Fs.read_text(p).is_none(); Fs.write_text(p, \"\"); a == Fs.read_text(p).is_none()",
        "Io.env(p).is_some()",
        "Io.arg(p.len()).is_some()",
        "let a = Io.read_file(p).is_none(); Fs.write_text(p, \"\"); a == Io.read_file(p).is_none()",
    ] {
        let source = format!(
            "module m fn f(p: str) -> bool uses {{ Fs, Io }} ensures |r| {{ r }} {{ {contract} }}"
        );
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert!(!report.tier0.has_errors(), "{source} {:?}", report.tier0);
        let proven = &axiom::verify::smt::VerifyStatus::Proven;
        assert_ne!(&report.tier1[0].status, proven, "{source}");
    }
}

#[test]
fn an_empty_argument_is_a_text_and_one_past_the_last_is_none() {
    let source = r#"module m
        fn size(index: u64) -> u64 uses { Io } {
            match Io.arg(index) { Some(text) => text.len() + 1, None => 0 }
        }
        fn main() -> u64 uses { Io } {
            Io.argc() * 10000 + size(1) * 1000 + size(2) * 100 + size(3) * 10 + size(4)
        }"#;
    let module = parse_module(source).unwrap();
    let mut world = Interpreter::new(&module, 1);
    world.world.cli_args = ["prog", "ab", "", "c"].map(String::from).to_vec();
    let found = world.call_fn("main", &mut []).unwrap().as_i128();
    assert_eq!(found, Some(43120));

    let root = std::env::temp_dir().join(format!("axiom-arguments-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    support::write_files(&root, &[("main.ax", source)]);
    // The direct backend and LLVM. The WASI program of `tests/e2e/language.rs` has arguments too.
    for engine in ALL.iter().filter(|engine| engine[0] == "build") {
        let mut build = Command::new(env!("CARGO_BIN_EXE_axiom"));
        build.args(["build", "main.ax"]);
        build.args(engine[1..].iter().filter(|arg| **arg != "--run"));
        let (status, out, err) = support::process::run(build, &root);
        assert!(status.success(), "{engine:?}\n{out}\n{err}");
        let mut program = Command::new("./prog");
        program.args(["ab", "", "c"]);
        let (_, out, err) = support::process::run(program, &root);
        assert_eq!(out, "[Axiom Native] 43120\n", "{engine:?}\n{err}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_text_that_can_be_missing_is_not_used_as_a_text() {
    let errors = |body: &str| {
        let source = format!(
            "module m fn count(s: str) -> u64 {{ s.len() }}
             struct Named {{ name: str }}
             fn f() -> u64 uses {{ Io, Out }} {{ {body} }}"
        );
        let module = parse_module(&source).unwrap();
        (axiom::check::check_module(&module).diagnostics.into_iter())
            .filter(|d| d.severity == "ERROR")
            .collect::<Vec<_>>()
    };
    for (body, code) in [
        ("let s: str = @; s.len()", "TYPE_MISMATCH"),
        ("let mut s = \"\"; s = @; s.len()", "TYPE_MISMATCH"),
        ("let s = @; s.len()", "UNKNOWN_METHOD"),
        ("let s = @; s.slice(0, 1).len()", "UNKNOWN_METHOD"),
        ("@.len()", "UNKNOWN_METHOD"),
        ("@.parse_u64().unwrap_or(0)", "UNKNOWN_METHOD"),
        ("count(@)", "TYPE_MISMATCH"),
        ("Out.str(@); 0", "TYPE_MISMATCH"),
        ("if @ == \"x\" { 1 } else { 0 }", "TYPE_MISMATCH"),
        (
            "let n = new Named { name: @ }; n.name.len()",
            "TYPE_MISMATCH",
        ),
    ] {
        for call in ["Io.read_file(\"x\")", "Io.arg(1)"] {
            let body = body.replace('@', call);
            let found = errors(&body);
            assert_eq!(found[0].code, code, "{body}: {found:?}");
            assert!(found[0].message.contains("Option<str>"), "{found:?}");
            let advice = found[0].suggestions.join(" ");
            assert!(advice.contains("can be `None`"), "{body}: {found:?}");
            assert!(advice.contains("`.unwrap_or(..)`"), "{body}: {found:?}");
        }
    }
    // Two different `Option` types need another change.
    let other = errors("let n: Option<u64> = Io.arg(1); n.unwrap_or(0)");
    assert_eq!(other[0].code, "TYPE_MISMATCH", "{other:?}");
    assert!(
        !other[0].suggestions.join(" ").contains("None"),
        "{other:?}"
    );
}

#[test]
fn a_zero_byte_is_a_byte_of_a_text() {
    let program = |body: &str| {
        on_bytes(&format!(
            "let mut b = StrBuf.new(); b.push_byte(65); b.push_byte(0); b.push_byte(66);
             let s = b.as_str(); {body}"
        ))
    };
    for (body, value) in [
        (
            "s.len() * 1000 + f\"{s}x\".len() * 100 + b.len() * 10 + yes(s == \"A\")",
            3430,
        ),
        (
            "let mut m = Map<str, u64>.new(); m[s] = 5; m[\"A\"] = 6; m.get_or(s, 0) * 10 + m.len()",
            52,
        ),
        (
            "let mut m = Map<str, u64>.new(); m[s] = 5; let keys = m.keys(); keys[0].len()",
            3,
        ),
        (
            "let mut t = StrBuf.new(); t.push_str(s); t.push_byte(67); t.len()",
            4,
        ),
        ("let t = f\"<{s}>\"; t.len()", 5),
        ("yes(s.contains(\"B\"))", 1),
    ] {
        engines::agree(&program(body), value);
    }
    let file = "Fs.write_text(\"zero.txt\", s); Io.read_file(\"zero.txt\").unwrap_or(\"\").len()";
    runs(&program(file), ALL, "3");
    let source = "module shown
         fn main() -> str {
             let mut b = StrBuf.new(); b.push_str(\"ab\"); b.push_byte(0); b.push_str(\"cd\");
             b.as_str()
         }";
    // Native code does not show a text that `main` returns.
    runs(source, &[&["run"]], "\"ab\0cd\"");
}

#[test]
fn no_text_function_stops_at_a_zero_byte() {
    // The value is the number of the first check that fails.
    let source = on_bytes(
        "let mut b = StrBuf.new(); b.push_byte(65); b.push_byte(0); b.push_byte(66);
         let s = b.as_str();
         let zero = s.slice(1, 2);
         let mut t = StrBuf.new(); t.push_str(s);
         if s.len() * 10 + t.len() != 33 { return 1; }
         for i in 0..8 { if of(48 + i, 49).len() != 2 { return 2; } }
         if s.len() != 3 { return 3; }
         if bytes(f\" {s} \".trim_ascii()) != 65000066 { return 4; }
         let parts = s.split(zero);
         if parts.len() != 2 || bytes(parts[0]) != 65 || bytes(parts[1]) != 66 { return 5; }
         let halves = s.split(\"B\");
         if halves[0].len() != 2 { return 6; }
         if bytes(s.replace(zero, \"x\")) != 65120066 { return 7; }
         if bytes(s.replace(\"B\", \"C\")) != 65000067 { return 8; }
         let words: Vec<str> = [\"a\", \"b\"];
         if bytes(words.join(zero)) != 97000098 { return 9; }
         let both: Vec<str> = [s, s];
         if both.join(\"-\").len() != 7 { return 10; }
         if f\"7{zero}\".parse_u64().unwrap_or(0) != 0 { return 11; }
         // `check` refuses `<` for texts, so the order comes from `sort`.
         let mut sorted: Vec<str> = [f\"{s.slice(0, 2)}C\", s];
         sorted.sort();
         if bytes(sorted[0]) != 65000066 { return 12; }
         42",
    );
    engines::agree(&source, 42);
}

#[test]
fn a_new_text_in_released_memory_has_its_own_length() {
    // Both calls make their texts at the same addresses.
    let source = "module released
        fn length(second: u64, more: u64) -> u64 {
            let mut n = 0;
            arena {
                let mut b = StrBuf.new();
                b.push_byte(65);
                b.push_byte(second);
                for _i in 0..more { b.push_byte(66); }
                let text = f\"{b.as_str()}\";
                n = text.len();
            }
            n
        }
        fn main() -> u64 {
            for _round in 0..20 {
                if length(0, 5) != 7 { return 1; }
                if length(67, 2) != 4 { return 2; }
            }
            42
        }";
    runs(source, ALL, "42");
}

#[test]
fn tasks_that_read_one_buffer_at_the_same_time_see_all_of_it() {
    let source = "module shared
        fn main() -> u64 uses { Task } {
            let mut b = StrBuf.new();
            for _i in 0..100 { b.push_byte(65); }
            b.push_byte(0);
            b.push_byte(66);
            let mut whole = 0;
            par_for _i in 0..2000 reduce(+: whole) {
                let text = b.as_str();
                if text.len() == 102 && text.byte_at_or(101, 0) == 66 { whole += 1; }
            }
            if whole == 2000 { 42 } else { 1 }
        }";
    runs(source, ALL, "42");
}

#[test]
fn a_text_with_a_zero_byte_has_the_same_length_from_comptime() {
    engines::agree(
        "module folded
         fn make() -> str {
             let mut b = StrBuf.new(); b.push_str(\"ab\"); b.push_byte(0); b.push_str(\"cd\");
             b.as_str()
         }
         fn main() -> u64 { let s: str = comptime(make()); s.len() }",
        5,
    );
}

#[test]
fn texts_count_for_the_arena_that_has_them() {
    let freed = results(
        "module freed
         fn main() -> u64 uses { Mem } {
             let before = Arena.freed_bytes();
             arena {
                 let parts = Str.concat(\"hello \", \"world\").split(\" \");
                 let n = parts.len();
             }
             Arena.freed_bytes() - before
         }",
    );
    assert!(
        freed[0] != "0" && freed.iter().all(|n| n == &freed[0]),
        "{freed:?}"
    );
}

#[test]
fn a_byte_is_found_after_a_zero_byte() {
    for (body, value) in [
        ("yes(Str.find_byte(s, 55, 0) == 2)", 1),
        ("yes(Str.find_byte(s, 0, 0) == 1)", 1),
        ("s.parse_u64_at(2).unwrap_or(0)", 7),
    ] {
        let source = on_bytes(&format!(
            "let mut b = StrBuf.new(); b.push_byte(65); b.push_byte(0); b.push_byte(55);
             let s = b.as_str(); {body}"
        ));
        engines::agree(&source, value);
    }
}

#[test]
fn trim_removes_the_same_characters_on_every_engine() {
    for (body, value) in [
        ("bytes(\"\u{a0}a\u{a0}\".trim_ascii())", 194160097194160),
        ("bytes(\" \t\u{3000}a\r\n \".trim_ascii())", 227128128097),
        ("\"\u{a0}7\".parse_u64().unwrap_or(0)", 0),
    ] {
        engines::agree(&on_bytes(body), value);
    }
    for byte in [11, 12] {
        let source = on_bytes(&format!(
            "let s = f\"{{of({byte}, 97)}}{{of({byte}, {byte})}}\"; bytes(s.trim_ascii())"
        ));
        let results = results(&source);
        assert!(
            results.iter().all(|r| r == &results[0]),
            "{byte}: {results:?}"
        );
    }
}

#[test]
fn trim_removes_each_byte_that_to_u64_skips() {
    // One bit for each byte 0..=32: 9 to 13, and 32.
    let source = on_bytes(
        "let spaces = 4294983168;
         let mut read = 0;
         let mut before = 0;
         let mut after = 0;
         let mut bit = 1;
         for b in 0..33 {
             if of(b, 55).parse_u64().unwrap_or(0) == 7 { read += bit; }
             if of(b, 55).trim_ascii() == \"7\" { before += bit; }
             if of(55, b).trim_ascii() == \"7\" { after += bit; }
             bit *= 2;
         }
         if read != spaces { return read; }
         if before != spaces { return before; }
         if after != spaces { return after; }
         42",
    );
    runs(&source, ALL, "42");
}

#[test]
fn a_buffer_snapshot_survives_intervening_mutation_and_aliased_self_append() {
    let source = r#"module alias_borrow
        fn grow(mut sb: StrBuf) -> u64 { sb.push_str("xy"); sb.len() }
        fn append(mut alias: StrBuf, text: str) { alias.push_str(text); }
        fn main() -> u64 {
            let mut sb = StrBuf.new();
            sb.push_str("ab");
            let formatted = f"<{sb.as_str()}{grow(mut sb)}>";
            if formatted != "<ab4>" { return 1; }
            if sb.as_str() != "abxy" { return 2; }

            let mut big = StrBuf.with_capacity(128);
            big.push_str("ab");
            append(mut big, big.as_str());
            if big.as_str() != "abab" { return 3; }
            42
        }"#;
    runs(source, ALL, "42");
    let second_name = source.replace(
        "append(mut big, big.as_str());",
        "let mut alias = big; alias.push_str(big.as_str());",
    );
    no_check(&second_name, "CONTAINER_ALIAS", "'alias' and 'big'");
}

#[test]
fn wasm_str_to_u64_matches_interpreter_table() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cases: &[(&str, u64)] = &[
        ("-5", 0),
        ("12abc", 0),
        ("99999999999999999999", 0),
        ("18446744073709551615", u64::MAX),
        ("18446744073709551616", 0),
        ("  +42 ", 42),
        ("+", 0),
        ("", 0),
        ("4 2", 0),
    ];

    let mut src = String::from("module str_to_u64_table\n");
    for (i, (text, _)) in cases.iter().enumerate() {
        src.push_str(&format!(
            "pub fn case_{i}() -> u64 {{ {text:?}.parse_u64().unwrap_or(0) }}\n"
        ));
    }
    let module = parse_module(&src).unwrap();

    for (i, (text, expected)) in cases.iter().enumerate() {
        let mut vm = Interpreter::new(&module, 1);
        assert_eq!(
            vm.call_fn(&format!("case_{i}"), &mut []).unwrap(),
            Value::U64(*expected),
            "interpreter on {text:?}"
        );
    }

    let wasm = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap();
    let mut script = String::from(
        r#"
        const assert = require('node:assert/strict');
        const env = { rpc_call: () => 0n, clock_now: () => 0n };
        const e = new WebAssembly.Instance(
            new WebAssembly.Module(require('node:fs').readFileSync(0)),
            { env }
        ).exports;
        "#,
    );
    for (i, (text, expected)) in cases.iter().enumerate() {
        script.push_str(&format!(
            "assert.equal(BigInt.asUintN(64, e.case_{i}()), {expected}n, {text:?});\n"
        ));
    }
    let mut node = Command::new("node")
        .args(["-e", &script])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required to execute Wasm");
    node.stdin.take().unwrap().write_all(&wasm.bytes).unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn long_interpolation_preserves_order_bytes_and_snapshots() {
    let source = r#"module pieces
        fn grow(mut sb: StrBuf) -> u64 { sb.push_str("x"); sb.len() }
        fn main() -> u64 {
            let mut sb = StrBuf.new();
            sb.push_byte(0);
            let s = f"中{sb.as_str()}:{grow(mut sb)}:{sb.as_str()}:{grow(mut sb)}:{true}!";
            sb.push_str("later");
            if s.len() != 17 || s.byte_at_or(3, 0) != 0 || s.byte_at_or(7, 0) != 0 { return 1; }
            if s.byte_at_or(5, 0) != 50 || s.byte_at_or(10, 0) != 51 || sb.len() != 8 { return 2; }
            42
        }"#;
    runs(source, ALL, "42");
}

#[test]
fn long_interpolation_keeps_every_digit_across_buffer_growth() {
    let parts = "ab{x}".repeat(64);
    let source = format!(
        r#"module growth
        fn render(x: u64) -> str {{ f"{parts}" }}
        fn main() -> u64 {{
            let s = render(18446744073709551615);
            if s == "{}" {{ 42 }} else {{ 0 }}
        }}"#,
        "ab18446744073709551615".repeat(64)
    );
    runs(&source, ALL, "42");
}

const SHOWS: &str = r#"module shows
struct P { a: u64, name: str }
struct Box<T> { x: T }
impl<T> Box<T> { fn show(self) -> str { f"{self.x}" } }
fn show<T>(x: T) -> str { f"<{x}>" }
fn each<T>(v: Vec<T>, text: fn(T) -> str) -> str {
    let mut all = "";
    for x in v { all = f"{all}{text(x)}"; }
    all
}
"#;

#[test]
fn a_value_without_a_text_is_refused_where_only_a_use_tells_its_type() {
    for (body, place, advice) in [
        (
            r#"let v = [1]; f"k{v.get(0)}""#,
            "Option<u64>",
            ".unwrap_or(..)",
        ),
        (
            r#"let v = [1]; let g = |x| f"k{x}"; g(v.get(0))"#,
            "Option<u64>",
            ".unwrap_or(..)",
        ),
        (
            r#"let g = |a| |b| f"{a}{b}"; let h = g(Some(1)); h(2)"#,
            "Option<u64>",
            "match",
        ),
        ("show([1].get(0))", "Option<u64>", ".unwrap_or(..)"),
        (r#"let k = show("k"); show([1])"#, "Vec", "its parts"),
        (
            "(new Box<Option<u64>> { x: Some(1) }).show()",
            "Option<u64>",
            "match",
        ),
        (
            r#"each([new P { a: 1, name: "n" }], |p| f"{p}")"#,
            "P",
            "its parts",
        ),
        (r#"comptime(f"{Some(1)}")"#, "Option<u64>", "match"),
    ] {
        let source = format!("{SHOWS}fn main() -> str {{ {body} }}");
        let (_, out, err) = run(&source, &["check"]);
        let report = format!("{source}\n{out}{err}");
        assert_eq!(report.matches("[NO_TEXT]").count(), 1, "{report}");
        let message = format!("a value of type `{place}");
        assert!(
            report.contains(&message) && report.contains(advice),
            "{report}"
        );
    }
}

#[test]
fn a_text_is_written_where_only_a_use_tells_its_type() {
    let source = format!(
        r#"{SHOWS}fn id<T>(x: T) -> T {{ x }}
fn parts<T>(v: Vec<T>, m: Map<u64, T>, b: Box<T>, d: T) -> str {{
    let g = |x| f"{{x}}";
    let c = g(d);
    f"{{v[0]}}{{id(v[0])}}{{v.get(7).unwrap_or(d)}}{{m.get_or(1, d)}}{{b.x}}{{c}}"
}}
fn main() -> u64 {{
    let g = |x| f"<{{x}}>";
    let (a, b, c, d) = (g("s"), g(2.5), g(true), g(4));
    let (e, h) = (show(1.5), show("k"));
    let calls = f"{{a}}{{b}}{{c}}{{d}}{{e}}{{h}}";
    let name = each([new P {{ a: 1, name: "q" }}], |p| f"{{p.a}}{{p.name}}");
    let box = (new Box<bool> {{ x: true }}).show();
    let words = parts(["v"], Map<u64, str>.new(), new Box<str> {{ x: "b" }}, "d");
    let numbers = parts([1.5], Map<u64, f64>.new(), new Box<f64> {{ x: 2.5 }}, 0.5);
    let all = f"{{calls}}|{{name}}|{{box}}|{{words}}|{{numbers}}";
    if all == "<s><2.5><true><4><1.5><k>|1q|true|vvddbd|1.51.50.50.52.50.5" {{ 42 }} else {{ 0 }}
}}"#
    );
    engines::runs(&source, engines::ALL, "42");
}
