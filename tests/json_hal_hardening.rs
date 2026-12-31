use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[path = "support/engines.rs"]
mod engines;
mod support;

struct Program(PathBuf);

impl Program {
    fn new(source: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "axiom-json-hal-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("main.ax"), source).unwrap();
        Self(dir)
    }

    fn cli(&self, action: &str, args: &[&str]) -> String {
        stdout(
            Command::new(env!("CARGO_BIN_EXE_axiom"))
                .current_dir(&self.0)
                .env("TMPDIR", &self.0)
                .env_remove("AXIOM_SEED")
                .args([action, "main.ax"])
                .args(args),
        )
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn stdout(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn has_clang() -> bool {
    Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
}

// Each backend returns the first failing case number, or 42 on success.
// Json.get_u64 is a separate Axiom implementation, so call the C scanner directly.
const JSON: &str = r#"module json_hardening
extern fn axiom_json_get_u64(json: str, key: str) -> u64;

fn rejected(text: str) -> bool {
    let doc = Json.parse(text);
    !doc.is_valid() && doc.len() == 0 && !doc.has("a") && !doc.has("ok")
}

fn invalid_docs() -> u64 {
    if !rejected("{\"a\":01}") { return 1; }
    if !rejected("{\"a\":-01}") { return 2; }
    if !rejected("00") { return 3; }
    if !rejected("{\"a\":+1}") { return 4; }
    if !rejected("{\"a\":1.}") { return 5; }
    if !rejected("{\"a\":1e+}") { return 6; }
    if !rejected("{\"ok\":\"hello\",\"bad\":01}") { return 7; }
    if !rejected("\"\\q\"") { return 8; }
    if !rejected("\"\\u12xz\"") { return 9; }
    if !rejected("\"\\uD800\"") { return 10; }
    if !rejected("\"\\uDC00\"") { return 11; }
    if !rejected("\"\\uD800\\u0041\"") { return 12; }
    if !rejected("{\"k\":\"\\uD800\"}") { return 13; }
    if !rejected("[\"\\uDC00\"]") { return 14; }
    if !rejected("{\"\\uDC00\":1}") { return 15; }
    let nul_val = Json.parse("{\"role\":\"admin\\u0000-not\"}");
    if nul_val.is_valid() || nul_val.len() != 0 || !Str.eq(sanitize(nul_val.get_str("role")), "") { return 37; }
    if !rejected("{\"a\\u0000b\":1}") { return 38; }
    if !rejected("{\"a\":[\"x\\u0000y\"]}") { return 39; }
    if !rejected("\"\\u0000\"") { return 40; }
    0
}

fn id_matches(text: str, expected: u64) -> bool {
    let doc = Json.parse(text);
    doc.is_valid() && doc.has("id") && sanitize(doc.get_u64("id")) == expected
}

fn numbers() -> u64 {
    if !id_matches("{\"id\":18446744073709551615}", U64.MAX) { return 16; }
    if !id_matches("{\"id\":18446744073709551616}", 0) { return 17; }
    if !id_matches("{\"id\":18446744073709551617}", 0) { return 18; }
    let doc = Json.parse("{\"q\":1.9,\"neg\":-5,\"exp\":2e3,\"z\":-0,\"zero\":0}");
    if !doc.is_valid() || doc.len() != 5 { return 19; }
    if sanitize(doc.get_u64("q")) != 0 || sanitize(doc.get_u64("neg")) != 0
        || sanitize(doc.get_u64("exp")) != 0 || sanitize(doc.get_u64("z")) != 0
        || sanitize(doc.get_u64("zero")) != 0 { return 20; }
    let typed = Json.parse("{\"flag\":true,\"one\":1}");
    if !typed.get_bool("flag") || sanitize(typed.get_u64("one")) != 1 { return 21; }
    if sanitize(typed.get_u64("flag")) != 0 || typed.get_bool("one")
        || !Str.eq(sanitize(typed.get_str("one")), "") { return 22; }
    0
}

fn decoded(text: str, expected: str) -> bool {
    let doc = Json.parse(text);
    doc.is_valid() && doc.has(expected) && Str.eq(sanitize(doc.get_str(expected)), expected)
}

fn strings() -> u64 {
    let escapes = "{\"\\\"\\\\\\/\\b\\f\\n\\r\\t\":\"\\\"\\\\\\/\\b\\f\\n\\r\\t\"}";
    if !decoded(escapes, "\"\\/BACKSPACE_FORMFEED\n\r\t") { return 23; }
    if !decoded("{\"\\u0041\\u00e9\\u4e2d\":\"\\u0041\\u00e9\\u4e2d\"}", "Aé中") { return 24; }
    if !decoded("{\"\\uD83D\\uDE00\":\"\\uD83D\\uDE00\"}", "😀") { return 25; }
    0
}

fn duplicates() -> u64 {
    let text = "{\"a\":1,\"a\":2,\"b\":\"first\",\"b\":\"second\"}";
    let doc = Json.parse(text);
    let obj = JsonObj.parse(text);
    if !doc.is_valid() || doc.len() != 2 || sanitize(doc.get_u64("a")) != 2
        || !Str.eq(sanitize(doc.get_str("b")), "second") { return 26; }
    if !obj.is_valid() || obj.len() != doc.len() || obj.get_u64("a") != sanitize(doc.get_u64("a"))
        || !Str.eq(obj.get_str("b"), sanitize(doc.get_str("b"))) { return 27; }
    let escaped = Json.parse("{\"a\":1,\"\\u0061\":9}");
    if !escaped.is_valid() || escaped.len() != 1 || sanitize(escaped.get_u64("a")) != 9 { return 28; }
    let mixed = Json.parse("{\"x\":\"old\",\"x\":7,\"y\":8,\"y\":\"new\"}");
    if !mixed.is_valid() || mixed.len() != 2 || sanitize(mixed.get_u64("x")) != 7
        || !Str.eq(sanitize(mixed.get_str("x")), "") || sanitize(mixed.get_u64("y")) != 0
        || !Str.eq(sanitize(mixed.get_str("y")), "new") { return 29; }
    0
}

fn main() -> u64 uses { Ffi, Mem } {
    let before = Mem.live_allocs();
    let invalid = invalid_docs();
    if invalid != 0 { return invalid; }
    if Mem.live_allocs() != before { return 30; }
    let numeric = numbers();
    if numeric != 0 { return numeric; }
    let decoded_strings = strings();
    if decoded_strings != 0 { return decoded_strings; }
    if Mem.live_allocs() != before { return 31; }
    let repeated = duplicates();
    if repeated != 0 { return repeated; }
    if Mem.live_allocs() != before { return 32; }
    if sanitize(axiom_json_get_u64("{\"id\":18446744073709551615}", "id")) != U64.MAX { return 33; }
    if sanitize(axiom_json_get_u64("{\"id\":18446744073709551617}", "id")) != 0 { return 34; }
    if sanitize(axiom_json_get_u64("{\"id\":01}", "id")) != 0 { return 35; }
    if sanitize(axiom_json_get_u64("{\"id\":1.9}", "id")) != 0 { return 36; }
    42
}
"#;

fn json_program() -> Program {
    // Axiom literals have no backspace or form-feed escape.
    Program::new(&JSON.replace("BACKSPACE_FORMFEED", "\x08\x0c"))
}

#[test]
fn json_interpreter() {
    let out = json_program().cli("run", &[]);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn json_jit() {
    let out = json_program().cli("run", &["--jit"]);
    assert!(
        out.contains("JIT") && out.trim_end().ends_with("=> 42"),
        "{out}"
    );
}

#[test]
fn json_llvm() {
    if !has_clang() {
        eprintln!("skipping LLVM JSON test: clang unavailable");
        return;
    }
    let out = json_program().cli("build", &["--target", "native", "-o", "./program", "--run"]);
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
}

// Each function returns 0, or the number of the first check that is wrong.
const OBJECTS: &str = r#"
fn keeps(text: str) -> bool {
    let o = JsonObj.parse(text);
    o.is_valid() && Str.eq(o.to_json(), text)
}

fn raw(o: JsonObj, key: str, text: str) -> bool {
    o.kind(key) == 5 && Str.eq(o.get_str(key), text) && o.get_u64(key) == 0 && !o.get_bool(key)
}

fn numbers() -> u64 {
    if !keeps("{\"a\":1.75,\"b\":3e8,\"c\":-5,\"d\":-0,\"e\":1e400,\"f\":0.10,\"g\":0}") { return 1; }
    if !keeps("{\"list\":[1.5,{\"x\":18446744073709551616}],\"nested\":{\"y\":\"\\u0000\"}}") { return 2; }
    let o = JsonObj.parse("{\"a\":1.75,\"b\":3e8,\"c\":-5,\"d\":\"7\",\"t\":true,\"one\":1,\"n\":null}");
    if !raw(o, "a", "1.75") || !raw(o, "b", "3e8") || !raw(o, "c", "-5") { return 3; }
    if o.kind("one") != 1 || o.get_u64("one") != 1 || o.get_bool("one") { return 4; }
    if o.get_u64("d") != 0 || o.get_u64("t") != 0 || o.get_u64("n") != 0 || !o.get_bool("t") { return 5; }
    0
}

fn big_integers() -> u64 {
    let text = "{\"max\":18446744073709551615,\"over\":18446744073709551616,\"nines\":99999999999999999999,\"long\":100000000000000000000,\"ok\":7}";
    let o = JsonObj.parse(text);
    if !keeps(text) || o.len() != 5 || o.get_u64("ok") != 7 { return 1; }
    if o.kind("max") != 1 || o.get_u64("max") != U64.MAX { return 2; }
    if !raw(o, "over", "18446744073709551616") || !raw(o, "nines", "99999999999999999999")
        || !raw(o, "long", "100000000000000000000") { return 3; }
    if sanitize(Json.get_u64(text, "max")) != U64.MAX || sanitize(Json.get_u64(text, "ok")) != 7 { return 4; }
    if sanitize(Json.get_u64(text, "over")) != 0 || sanitize(Json.get_u64(text, "nines")) != 0
        || sanitize(Json.get_u64(text, "long")) != 0 { return 5; }
    if sanitize(Json.get_u64("{\"a\":1.5}", "a")) != 0 || sanitize(Json.get_u64("{\"a\":3e8}", "a")) != 0
        || sanitize(Json.get_u64("{\"a\":\"5\"}", "a")) != 0 || sanitize(Json.get_u64("{}", "a")) != 0 { return 6; }
    0
}

fn holds(o: JsonObj) -> bool {
    o.is_valid() && o.len() == 2 && Str.eq(o.get_str("CONTROLS"), "é中😀") && Str.eq(o.get_str("é😀"), "CONTROLS")
}

fn refused(text: str) -> bool {
    let o = JsonObj.parse(text);
    !o.is_valid()
}

fn texts() -> u64 {
    let o = JsonObj.parse("{\"\\u0001\\b\\f\\n\\r\\t\\/\\\"\\\\\":\"\\u00e9\\u4E2d\\uD83D\\uDE00\",\"\\u00E9\\ud83d\\ude00\":\"\\u0001\\u0008\\u000c\\u000A\\u000d\\u0009\\u002F\\u0022\\u005c\"}");
    if !holds(o) { return 1; }
    if !holds(JsonObj.parse(o.to_json())) { return 2; }
    if !refused("{\"a\":\"x\\u0000\"}") || !refused("{\"\\u0000\":1}") { return 3; }
    if !refused("{\"a\":\"\\uD800\"}") || !refused("{\"a\":\"\\uDC00\"}") || !refused("{\"\\uD800x\":1}") { return 4; }
    if !refused("{\"a\":\"\\uD800\\u0041\"}") || !refused("{\"a\":\"\\uD800\\n\"}") || !refused("{\"a\":\"\\uDBFF\\uE000\"}") { return 5; }
    0
}

fn only_objects() -> u64 {
    if !refused("[1,2]") || !refused("7") || !refused("\"a\"") || !refused(" [ ] ") || !refused("") { return 1; }
    if refused("{}") || refused(" { } ") || refused("{\"a\":[1,2]}") { return 2; }
    0
}

fn id(text: str) -> u64 { sanitize(Json.get_u64(text, "id")) }

fn whole_numbers() -> u64 {
    if id("{\"id\":7abc}") != 0 || id("{\"id\":7 8}") != 0 || id("{\"id\":7]") != 0 || id("{\"id\":07}") != 0 { return 1; }
    if id("{\"id\":7") != 0 || id("{\"id\":7  ") != 0 { return 2; }
    if id("{\"id\":7}") != 7 || id("{\"id\":7 }") != 7 || id("{\"id\":7,\"b\":1}") != 7 || id("{\"id\":7\n}") != 7 { return 3; }
    0
}

fn levels() -> u64 {
    let mut value = "1";
    for level in 1..70 {
        let text = Str.concat("{\"a\":", Str.concat(value, "}"));
        let o = JsonObj.parse(text);
        let fits = level <= 64;
        if o.is_valid() != fits || Json.is_valid(text) != fits { return level; }
        value = Str.concat("[", Str.concat(value, "]"));
    }
    0
}
"#;

fn objects(main: &str) -> String {
    let functions = OBJECTS.replace("CONTROLS", "\x01\x08\x0c\\n\\r\\t/\\\"\\\\");
    format!("module json_objects\n{functions}\nfn main() -> u64 uses {{ Mem }} {{ {main} }}")
}

#[test]
fn json_object_keeps_every_number_and_text() {
    engines::agree(&objects("numbers() * 10 + texts()"), 0);
    // Also when the parser stops in the middle of a document.
    for checks in ["numbers", "big_integers", "texts"] {
        let leaks = format!(
            "let before = Mem.live_allocs(); if {checks}() != 0 {{ return 1; }}
             if Mem.live_allocs() == before {{ 42 }} else {{ 2 }}"
        );
        engines::runs(&objects(&leaks), engines::ALL, "42");
    }
}

#[test]
fn json_integer_above_u64_does_not_stop_the_program() {
    engines::agree(&objects("big_integers()"), 0);
}

#[test]
fn json_takes_only_an_object_and_whole_numbers() {
    engines::agree(&objects("only_objects() * 10 + whole_numbers()"), 0);
}

#[test]
fn json_has_one_limit_of_depth() {
    engines::agree(&objects("levels()"), 0);
}

#[test]
fn json_escape_gives_a_text_of_its_own() {
    // The second call can have the memory that the buffer of the first one had.
    engines::agree(
        r#"module json_escape
        fn escaped(text: str) -> str {
            let mut b = StrBuf.new();
            b.push_str(text);
            Json.escape(b.as_str())
        }
        fn main() -> u64 {
            let first = escaped("plain");
            let second = escaped("other");
            let quoted = escaped("a\"b");
            if !Str.eq(first, "plain") || !Str.eq(second, "other") { return 1; }
            if !Str.eq(quoted, "a\\\"b") || !Str.eq(escaped(""), "") { return 2; }
            42
        }"#,
        42,
    );
}

#[test]
fn json_decodes_only_a_whole_string_token() {
    // The last two are tokens, one of them inside of a longer text.
    let ranges = [
        (r#""\\", 0, 1"#, ""),
        (r#""\\é", 0, 3"#, ""),
        (r#""\"abc\"", 3, 1"#, ""),
        (r#""\"abc\"", 1, 4"#, ""),
        (r#""\"\\uGGGG\"", 0, 8"#, ""),
        (r#""", 0, 0"#, ""),
        (r#""", 0, 1"#, ""),
        (r#""\"a\"", 0, 2"#, ""),
        (r#""\"a\"", 7, 4"#, ""),
        (r#""\"a", 0, 3"#, ""),
        (r#""\"a\"b", 0, 4"#, ""),
        (r#""\"a\"", 0, U64.MAX"#, ""),
        (r#""\"a\"", U64.MAX, U64.MAX"#, ""),
        (r#""\"\"", 0, 2"#, r#"\"\""#),
        (r#""x\"\\u00e9\\ud83d\\ude00\"y", 1, 21"#, r#"\"é😀\""#),
    ];
    let checks: String = (ranges.iter().enumerate())
        .map(|(i, (range, text))| {
            format!("if !Str.eq(__json_decode_str({range}), \"{text}\") {{ return {i}; }}\n")
        })
        .collect();
    engines::agree(
        &format!("module json_ranges\nfn main() -> u64 {{ let o = JsonObj.new(); {checks} 42 }}"),
        42,
    );
}

#[test]
fn json_leaves_the_names_of_structs_to_the_program() {
    engines::agree(
        r#"module json_names
        struct JsonUtf8 { len: u64 }
        struct _Priv { n: u64 }
        fn main() -> u64 {
            let u = new JsonUtf8 { len: 40 };
            let p = new _Priv { n: 2 };
            let o = JsonObj.parse("{\"a\":1}");
            if o.is_valid() { u.len + p.n } else { 99 }
        }"#,
        42,
    );
}

const HAL: &str = r#"module hal_hardening
fn main() -> u64 uses { Clock, Rand, Console } {
    let clock = Clock.now();
    let random = Rand.next_u64();
    Console.print("clock", clock);
    Console.print("random", random);
    0
}
"#;

fn sample(binary: &Path, seed: Option<&str>) -> (u64, u64) {
    let mut cmd = Command::new(binary);
    if let Some(seed) = seed {
        cmd.env("AXIOM_SEED", seed);
    } else {
        cmd.env_remove("AXIOM_SEED");
    }
    let out = stdout(&mut cmd);
    let read = |prefix| {
        out.lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("missing {prefix}value in {out:?}"))
    };
    (read("clock "), read("random "))
}

fn check_hal(flags: &[&str]) {
    let program = Program::new(HAL);
    program.cli("build", &[flags, &["-o", "./program"]].concat());
    let binary = program.0.join("program");
    let real_random = || {
        let (clock, random) = sample(&binary, None);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_ne!(clock, 1_700_000_002);
        assert!(clock.abs_diff(now) <= 15, "clock={clock}, host={now}");
        assert_ne!(random, 973_819_730_272_012_410);
        random
    };
    assert_ne!(real_random(), real_random());
    let seeded = sample(&binary, Some("0x4242"));
    assert_eq!(seeded, sample(&binary, Some("0x4242")));
    assert_eq!(seeded.0, 1_700_000_000 + 0x4242 + 1);
}

#[test]
fn hal_llvm() {
    if !has_clang() {
        eprintln!("skipping LLVM HAL test: clang unavailable");
        return;
    }
    check_hal(&["--target", "native"]);
}

#[test]
fn json_large_object_linear_scaling() {
    if !has_clang() {
        eprintln!("skipping LLVM large JSON test: clang unavailable");
        return;
    }
    const KEYS: usize = 30_000;
    let src = r#"module json_large
fn parse_once(raw: str) -> u64 {
    let doc = Json.parse(raw);
    if !doc.is_valid() || doc.len() != 30000 { return 1; }
    if sanitize(doc.get_u64("k0")) != 999999 { return 2; }
    if sanitize(doc.get_u64("k15000")) != 15000 { return 3; }
    if sanitize(doc.get_u64("k29999")) != 888888 { return 4; }
    if doc.has("missing") { return 5; }
    42
}
fn main() -> u64 uses { Fs, Mem } {
    let raw = sanitize(Fs.read_text("./large.json"));
    let before = Mem.live_allocs();
    let res = parse_once(raw);
    if Mem.live_allocs() != before { return 6; }
    res
}
"#;
    let program = Program::new(src);
    let mut payload = String::with_capacity(KEYS * 16 + 64);
    payload.push('{');
    for i in 0..KEYS {
        if i > 0 {
            payload.push(',');
        }
        let _ = write!(&mut payload, "\"k{i}\":{i}");
    }
    payload.push_str(",\"k0\":999999,\"k29999\":888888}");
    fs::write(program.0.join("large.json"), payload).unwrap();

    program.cli("build", &["--target", "native", "-o", "./program"]);
    let start = Instant::now();
    let out = stdout(Command::new(program.0.join("program")).current_dir(&program.0));
    let elapsed = start.elapsed();
    assert!(out.trim_end().ends_with("[Axiom Native] 42"), "{out}");
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "30k-key Json.parse took {elapsed:?} (expected linear-time milliseconds)"
    );
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn hal_fast() {
    check_hal(&["--fast"]);
}
