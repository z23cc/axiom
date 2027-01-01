use crate::engines;
use crate::support;

use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, RuntimeFault, Value};
use engines::{ALL, no_check, runs};

const SOURCE: &str = r#"pure module string_checks
type Name = str;
struct Label { text: str }

fn join(prefix: str) -> Name { Str.concat(prefix, "iom") }

fn main() -> u64 {
    if !("abc" == "abc") || "abc" != "abc" { return 1; }
    if "abc" == "abd" || !("abc" != "abd") { return 2; }
    if !("" == "") || "" != "" || "" == "a" || !("a" != "") { return 3; }
    let escaped = "a\n\"\\";
    if escaped != Str.concat("a\n", "\"\\") || escaped == "a\\n\"\\" { return 4; }

    // Equal contents built with different splits must compare equal across allocations.
    let s: Name = join("ax");
    let other = Str.concat("axi", "om");
    if !(s == other) || s != other || s != "axiom" { return 5; }
    if s == Str.concat("ax", "ion") || !(s != "ax") { return 6; }
    if s.len() != 5 || escaped.len() != 4 || "".len() != 0 || "ax".len() != 2 { return 7; }
    let label = new Label { text: other };
    if label.text.len() != 5 || label.text != join("ax") { return 8; }
    if join("a").len() != 4 || Str.concat(label.text, "!").len() != 6 { return 9; }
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
{ Str.concat(s, "!") }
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
    if Str.eq(sb.as_str(), "{text}") {{ 42 }} else {{ 100 + sb.len() }}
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
fn counts() -> Map<u64, u64> {{ let mut m = Map<u64, u64>.new(); m.set(1, 2); m }}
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
        "new Option<u64>.Some { value: 7 }",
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
            for args in &engines::ALL[1..] {
                let (exit, out, err) = run(&source, args);
                let report = format!("{args:?}: {source}\n{exit:?}\nstdout: {out}\nstderr: {err}");
                assert!(!out.lines().any(|line| line == "ran"), "{report}");
                match exit {
                    Some(1) => assert!(
                        err.contains("line 8: ") && err.contains("has no text"),
                        "{report}"
                    ),
                    // `check` refuses the program before the build.
                    Some(2) => {}
                    _ => panic!("{report}"),
                }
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
    if Str.eq(f"{c} {d} {r} {f} {n}", "7 -3 1.5 true ax") { 42 } else { 0 }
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
            let s = Str.concat("ab", "7");
            let digits = Str.concat("99999999", "99999999");
            let mut found = 0;
            for i in 3..200 { if Str.parse_u64_at(s, i) != 0 { found = found + 1; } }
            if Str.parse_u64_at(s, 18446744073709551615) != 0 { found = found + 1; }
            if Str.parse_u64_at(s, 2) == 7 && digits.len() == 16 { found } else { 1000 }
        }"#;
    runs(parse, ALL, "0");

    for (body, value) in [
        // `start + len` wraps to a small number.
        ("yes(Str.slice_eq(s, big, 3, big, 3))", "0"),
        ("yes(Str.slice_eq(s, 0, 3, big, 3))", "0"),
        ("yes(Str.slice_eq(s, 0, 3, 3, 3))", "1"),
        ("yes(Str.eq_slice(s, big, 3, \"abc\"))", "0"),
        ("yes(Str.eq_slice(s, 4, 3, \"bc\"))", "0"),
        ("yes(Str.eq_slice(s, 3, 3, \"abc\"))", "1"),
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
                 let mut b = StrBuf.new(); b.push_str(\"kept\"); Str.replace(b.as_str(), \"\", \"q\")
             }",
            "let s = text(); reuse(); if s == \"kept\" { 42 } else { 0 }",
        ),
        (
            "",
            "let mut b = StrBuf.new();
             let mut all = Vec<str>.new();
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
                 if Str.slice(s, i * 10, i * 10 + 10) != \"0123456789\" { return i; }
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
            if Str.to_u64("-5") == 0 { bits = bits + 1; }
            if Str.to_u64("12abc") == 0 { bits = bits + 2; }
            if Str.to_u64("99999999999999999999") == 0 { bits = bits + 4; }
            if Str.to_u64("18446744073709551616") == 0 { bits = bits + 8; }
            if Str.to_u64("18446744073709551615") == 18446744073709551615 { bits = bits + 16; }
            if Str.to_u64("  +42  ") == 42 { bits = bits + 32; }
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
                 m.set({set}, \"v\");
                 let s = m.get({get});
                 let mut counts = Map<str, u64>.new();
                 counts.set(s, 7);
                 let mut bits = 0;
                 if s == \"\" {{ bits = bits + 1; }}
                 if Str.contains(s, \"\") {{ bits = bits + 2; }}
                 if s.len() == 0 {{ bits = bits + 4; }}
                 if counts.get(\"\") == 7 && counts.get(s) == 7 {{ bits = bits + 8; }}
                 if m.get({set}) == \"v\" {{ bits = bits + 16; }}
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
             for i in 0..s.len() {{ n = n * 1000 + Str.byte_at(s, i); }}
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
        ("bytes(Str.slice(\"é\", 1, 2))", 169),
        (
            "yes(Str.concat(Str.slice(\"é\", 0, 1), Str.slice(\"é\", 1, 2)) == \"é\")",
            1,
        ),
        (
            "bytes(Str.concat(of(255, 128), Str.slice(\"é\", 0, 1)))",
            255128195,
        ),
        (
            "let mut t = StrBuf.new(); t.push_str(\"a\"); t.push_str(of(255, 128));
             bytes(t.as_str())",
            97255128,
        ),
        ("let s = of(255, 128); bytes(f\"<{s}>\")", 60255128062),
        (
            "let p = Str.split(\"é\", \"\"); bytes(p[0]) * 1000 + bytes(p[1])",
            195169,
        ),
        (
            "bytes(Str.replace(\"aé\", Str.slice(\"é\", 0, 1), \"x\"))",
            97120169,
        ),
        ("bytes(Str.to_lower(of(255, 65)))", 255097),
        ("yes(Str.contains(\"é\", Str.slice(\"é\", 1, 2)))", 1),
        (
            "let mut v: Vec<str> = [Str.slice(of(255, 1), 0, 1), Str.slice(of(128, 1), 0, 1)];
             v.sort(); bytes(v[0]) * 1000 + bytes(v[1])",
            128255,
        ),
    ] {
        engines::agree(&on_bytes(body), value);
    }
    for body in [
        "let s = sanitize(Fs.read_text(\"bytes.txt\"));
         s.len() * 1000000 + Str.byte_at(s, 0) * 1000 + Str.byte_at(s, 1)",
        "bytes(Io.read_file(\"bytes.txt\")) + 2000000",
    ] {
        let write = "Fs.write_text(\"bytes.txt\", of(255, 128));";
        runs(&on_bytes(&format!("{write} {body}")), ALL, "2255128");
    }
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
            "Str.len(s) * 1000 + Str.len(Str.concat(s, \"x\")) * 100 + b.len() * 10 + yes(s == \"A\")",
            3430,
        ),
        (
            "let mut m = Map<str, u64>.new(); m.set(s, 5); m.set(\"A\", 6); m.get(s) * 10 + m.len()",
            52,
        ),
        (
            "let mut m = Map<str, u64>.new(); m.set(s, 5); let keys = m.keys(); keys.get(0).len()",
            3,
        ),
        (
            "let mut t = StrBuf.new(); t.push_str(s); t.push_byte(67); t.len()",
            4,
        ),
        ("let t = f\"<{s}>\"; t.len()", 5),
        ("yes(Str.contains(s, \"B\"))", 1),
    ] {
        engines::agree(&program(body), value);
    }
    let file = "Fs.write_text(\"zero.txt\", s); Io.read_file(\"zero.txt\").len()";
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
         let zero = Str.slice(s, 1, 2);
         let mut t = StrBuf.new(); t.push_str(s);
         if s.len() * 10 + t.len() != 33 { return 1; }
         for i in 0..8 { if of(48 + i, 49).len() != 2 { return 2; } }
         if s.len() != 3 { return 3; }
         if bytes(Str.trim(Str.concat(\" \", Str.concat(s, \" \")))) != 65000066 { return 4; }
         let parts = Str.split(s, zero);
         if parts.len() != 2 || bytes(parts[0]) != 65 || bytes(parts[1]) != 66 { return 5; }
         let halves = Str.split(s, \"B\");
         if halves[0].len() != 2 { return 6; }
         if bytes(Str.replace(s, zero, \"x\")) != 65120066 { return 7; }
         if bytes(Str.replace(s, \"B\", \"C\")) != 65000067 { return 8; }
         let words: Vec<str> = [\"a\", \"b\"];
         if bytes(Str.join(words, zero)) != 97000098 { return 9; }
         let both: Vec<str> = [s, s];
         if Str.join(both, \"-\").len() != 7 { return 10; }
         if Str.to_u64(Str.concat(\"7\", zero)) != 0 { return 11; }
         // `check` refuses `<` for texts, so the order comes from `sort`.
         let mut sorted: Vec<str> = [Str.concat(Str.slice(s, 0, 2), \"C\"), s];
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
                let text = Str.concat(b.as_str(), \"\");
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
                if text.len() == 102 && Str.byte_at(text, 101) == 66 { whole = whole + 1; }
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
                 let parts = Str.split(Str.concat(\"hello \", \"world\"), \" \");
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
        ("Str.parse_u64_at(s, 2)", 7),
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
        ("bytes(Str.trim(\"\u{a0}a\u{a0}\"))", 194160097194160),
        ("bytes(Str.trim(\" \t\u{3000}a\r\n \"))", 227128128097),
        ("Str.to_u64(\"\u{a0}7\")", 0),
    ] {
        engines::agree(&on_bytes(body), value);
    }
    for byte in [11, 12] {
        let source = on_bytes(&format!(
            "let s = Str.concat(of({byte}, 97), of({byte}, {byte})); bytes(Str.trim(s))"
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
             if Str.to_u64(of(b, 55)) == 7 { read = read + bit; }
             if Str.trim(of(b, 55)) == \"7\" { before = before + bit; }
             if Str.trim(of(55, b)) == \"7\" { after = after + bit; }
             bit = bit * 2;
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
            "fn case_{i}() -> u64 {{ Str.to_u64({text:?}) }}\n"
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
            if s.len() != 17 || Str.byte_at(s, 3) != 0 || Str.byte_at(s, 7) != 0 { return 1; }
            if Str.byte_at(s, 5) != 50 || Str.byte_at(s, 10) != 51 || sb.len() != 8 { return 2; }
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
