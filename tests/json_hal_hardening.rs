use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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

fn main() -> u64 uses { Ffi } {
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
fn main() -> u64 uses { Fs } {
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
