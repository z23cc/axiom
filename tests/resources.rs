use std::fs;
use std::path::Path;
use std::process::Command;

const RESOURCES: &str = r#"module early
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("released", self.id); }
}
fn consume(take g: Guard, take d: JsonDoc, early: bool) -> u64 uses { Console, Net } {
    let router = HttpRouter.new();
    let gg = Gguf.new();
    let kv = KvCache.new(4, 4);
    let tok = Tokenizer.new();
    if early { return g.id; }
    g.id + 1
}
fn once(early: bool) -> u64 uses { Console, Net } {
    let g = new Guard { id: 20 };
    let d = Json.parse("{}");
    let v = consume(take g, take d, early);
    v
}
fn main() -> u64 uses { Console, Mem, Net } {
    let init = Mem.live_allocs();
    let start = Mem.freed_allocs();
    let a = once(true);
    let b = once(false);
    let done = Mem.freed_allocs();
    let live = Mem.live_allocs();
    Console.print("freed", done - start, "live", live - init);
    a + b
}
"#;

const IMPORT: &str = r#"module ffi_import
import std_ffi;
fn consume(take b: OwnedBuffer) -> u64 uses { Ffi } { b.size }
fn main() -> u64 uses { Ffi } {
    let a = alloc_buffer(41);
    consume(take a)
}
"#;

fn cli(name: &str, source: &str, args: &[&str], code: i32) -> String {
    let dir = std::env::temp_dir().join(format!("axiom-{name}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("main.ax"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(&dir)
        .args(args)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(output.status.code(), Some(code), "{name}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn assert_released(output: &str) {
    let events: Vec<_> = output
        .lines()
        .filter(|line| line.starts_with("released ") || line.starts_with("freed "))
        .collect();
    assert_eq!(
        events,
        ["released 20", "released 20", "freed 10 live 0"],
        "{output}"
    );
}

#[test]
fn interpreter_releases_moved_resources_and_imports_std_ffi() {
    let output = cli("interp-drop", RESOURCES, &["run", "main.ax"], 0);
    assert_released(&output);
    assert!(output.trim_end().ends_with("=> 41"), "{output}");
    let ffi = cli("interp-ffi", IMPORT, &["run", "main.ax"], 0);
    assert!(ffi.trim_end().ends_with("=> 41"), "{ffi}");
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit_drops_resources_on_early_and_normal_return() {
    let output = cli("jit-drop", RESOURCES, &["run", "main.ax", "--jit"], 0);
    assert_released(&output);
    assert!(
        output.contains("JIT") && output.trim_end().ends_with("=> 41"),
        "{output}"
    );
    let ffi = cli("jit-ffi", IMPORT, &["run", "main.ax", "--jit"], 0);
    assert!(
        ffi.contains("JIT") && ffi.trim_end().ends_with("=> 41"),
        "{ffi}"
    );
}

#[test]
fn llvm_releases_moved_resources_and_imports_std_ffi() {
    if !Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        && Command::new("clang").arg("--version").output().is_err()
    {
        eprintln!("skipping LLVM resource tests: clang unavailable");
        return;
    }
    let args = [
        "build",
        "main.ax",
        "--target",
        "native",
        "-o",
        "./program",
        "--run",
    ];
    let output = cli("llvm-drop", RESOURCES, &args, 0);
    assert_released(&output);
    assert!(output.trim_end().ends_with("[Axiom Native] 41"), "{output}");
    let ffi = cli("llvm-ffi", IMPORT, &args, 0);
    assert!(ffi.trim_end().ends_with("[Axiom Native] 41"), "{ffi}");
}

const PURE_AXIOM_BYTES_AND_TOKENIZER: &str = r#"module bytes_tok_test

struct Counter { val: u64 }
fn bump(mut x: u64) {
    x += 10;
}
impl Counter {
    fn inc(mut self) {
        bump(mut self.val);
    }
}

fn run_bytes_and_tok() -> u64 {
    let mut b = Bytes.from_str("hello");
    b.push(33);
    b.set(0, 72);
    let prefix = Bytes.from_str("Hel");
    let sub = b.slice(0, 3);
    let eq_ok: u64 = if sub.eq(prefix) { 1 } else { 0 };
    let sw_ok: u64 = if b.starts_with(prefix) { 1 } else { 0 };
    let idx_o = b.find_byte(111, 0);
    let idx_miss = b.find_byte(122, 0);
    let byte_check: u64 = "Axiom".byte_at_or(0, 0) + b.get(5) + b.len();

    let mut tok = Tokenizer.new();
    let t0: u64 = tok.add_token("he");
    let t1: u64 = tok.add_token("llo");
    let ids = tok.encode("hello");
    let dec: str = tok.decode(ids);
    let dec_ok: u64 = if dec == "hello" { 1 } else { 0 };

    let mut c = new Counter { val: 5 };
    c.inc();

    let find_ok: u64 = if idx_o.unwrap_or(0) == 4 && idx_miss.is_none() { 1 } else { 0 };
    // 1 + 1 + 1 + (65 + 33 + 6) + (0 + 1 + 2) + 1 + 15 = 126
    eq_ok + sw_ok + find_ok + byte_check + t0 + t1 + tok.vocab_size() + dec_ok + c.val
}

fn main() -> u64 uses { Console, Mem } {
    let live0 = Mem.live_allocs();
    let freed0 = Mem.freed_allocs();
    let res = run_bytes_and_tok();
    let live1 = Mem.live_allocs();
    let freed1 = Mem.freed_allocs();
    Console.print("bytes_tok", res, "live", live1 - live0, "freed_gt0", if freed1 > freed0 { 1 } else { 0 });
    res
}
"#;

#[test]
fn pure_axiom_bytes_tokenizer_and_mut_self_fields_zero_leak() {
    let interp = cli(
        "interp-bytes-tok",
        PURE_AXIOM_BYTES_AND_TOKENIZER,
        &["run", "main.ax"],
        0,
    );
    assert!(
        interp.contains("bytes_tok 126 live 0") && interp.trim_end().ends_with("=> 126"),
        "{interp}"
    );

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let jit = cli(
            "jit-bytes-tok",
            PURE_AXIOM_BYTES_AND_TOKENIZER,
            &["run", "main.ax", "--jit"],
            0,
        );
        assert!(
            jit.contains("bytes_tok 126 live 0 freed_gt0 1") && jit.trim_end().ends_with("=> 126"),
            "{jit}"
        );
    }

    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm = cli(
            "llvm-bytes-tok",
            PURE_AXIOM_BYTES_AND_TOKENIZER,
            &[
                "build",
                "main.ax",
                "--target",
                "native",
                "-o",
                "./program",
                "--run",
            ],
            0,
        );
        assert!(
            llvm.contains("bytes_tok 126 live 0 freed_gt0 1")
                && llvm.trim_end().ends_with("[Axiom Native] 126"),
            "{llvm}"
        );
    }

    let immut_err = cli(
        "immut-bytes-tok",
        "module m\nfn main() -> u64 { let b = Bytes.new(); b.push(1); b.len() }\n",
        &["check", "main.ax"],
        2,
    );
    assert!(
        immut_err.contains("[IMMUTABLE_MUTATION]"),
        "expected IMMUTABLE_MUTATION on immutable Bytes.push: {immut_err}"
    );
}

#[test]
fn virtual_os_hal_deterministic_jit_and_llvm_match_interpreter() {
    let clock_rand_src = r#"module dst_hal
fn main() -> u64 uses { Clock, Rand } {
    let c1: u64 = Clock.unix_seconds();
    let c2: u64 = Clock.unix_seconds();
    let r1: u64 = Rand.next_u64() & 65535;
    let r2: u64 = Rand.next_u64() & 65535;
    (c2 - c1) * 1000000 + (c1 % 1000) * 1000 + ((r1 ^ r2) % 997)
}
"#;
    let interp = cli(
        "hal-interp",
        clock_rand_src,
        &["run", "main.ax", "--seed", "0x1234"],
        0,
    );
    let interp_val = interp
        .trim_end()
        .rsplit("=> ")
        .next()
        .expect("interp result")
        .to_string();

    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let jit1 = cli(
            "hal-jit-1",
            clock_rand_src,
            &["run", "main.ax", "--jit", "--seed", "0x1234"],
            0,
        );
        let jit2 = cli(
            "hal-jit-2",
            clock_rand_src,
            &["run", "main.ax", "--jit", "--seed", "0x1234"],
            0,
        );
        let jit_other = cli(
            "hal-jit-other",
            clock_rand_src,
            &["run", "main.ax", "--jit", "--seed", "0x5678"],
            0,
        );
        assert!(jit1.contains("virtual-hal=0x0000000000001234"), "{jit1}");
        let jit1_val = jit1.trim_end().rsplit("=> ").next().unwrap();
        let jit2_val = jit2.trim_end().rsplit("=> ").next().unwrap();
        let jit_other_val = jit_other.trim_end().rsplit("=> ").next().unwrap();
        assert_eq!(jit1_val, interp_val, "JIT DST must match Interpreter DST");
        assert_eq!(jit1_val, jit2_val, "same seed must replay bit-identically");
        assert_ne!(jit1_val, jit_other_val, "different seed must diverge");

        let time_src = r#"module dst_time
fn main() -> u64 uses { Clock } {
    let t0: u64 = Clock.monotonic_ns();
    let t1: u64 = Clock.monotonic_ns();
    let ms: u64 = Clock.monotonic_ms();
    let us: u64 = Clock.monotonic_us();
    (t1 - t0) + (ms % 10000) + (us % 10000)
}
"#;
        let tm1 = cli(
            "hal-time-1",
            time_src,
            &["run", "main.ax", "--jit", "--seed", "0xBEEF"],
            0,
        );
        let tm2 = cli(
            "hal-time-2",
            time_src,
            &["run", "main.ax", "--jit", "--seed", "0xBEEF"],
            0,
        );
        let v1 = tm1.trim_end().rsplit("=> ").next().unwrap();
        let v2 = tm2.trim_end().rsplit("=> ").next().unwrap();
        assert_eq!(v1, v2, "virtual clock readings must be deterministic");
    }

    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let dir = std::env::temp_dir().join(format!("axiom-hal-llvm-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.ax"), clock_rand_src).unwrap();
        let build = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(&dir)
            .args(["build", "main.ax", "--target", "native", "-o", "./prog"])
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let r1 = Command::new(dir.join("prog"))
            .env("AXIOM_SEED", "0x1234")
            .output()
            .unwrap();
        let r2 = Command::new(dir.join("prog"))
            .env("AXIOM_SEED", "0x1234")
            .output()
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let s1 = String::from_utf8(r1.stdout).unwrap();
        let s2 = String::from_utf8(r2.stdout).unwrap();
        assert_eq!(s1, s2);
        assert!(
            s1.trim_end()
                .ends_with(&format!("[Axiom Native] {interp_val}")),
            "expected LLVM AXIOM_SEED=0x1234 to match interpreter {interp_val}, got: {s1}"
        );
    }
}

#[test]
fn real_pc_axdbg01_debug_map_and_llvm_dwarf_debug_build() {
    let src = r#"module dbg_real_pc
fn helper_small(x: u64) -> u64 {
    x + 7
}
fn helper_larger(n: u64) -> u64 {
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        acc += helper_small(i);
        i += 1;
    }
    acc
}
fn main() -> u64 {
    helper_larger(10)
}
"#;
    let dir = std::env::temp_dir().join(format!("axiom-dbg-real-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("dbg.ax");
    fs::write(&src_path, src).unwrap();

    // Pin both formats explicitly. --fast selects the host target.
    let a64_bin = dir.join("prog_a64");
    let build_a64 = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "build",
            src_path.to_str().unwrap(),
            "--target",
            "arm64-fast",
            "--debug",
            "-o",
            a64_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(build_a64.status.success(), "{build_a64:?}");
    let dmap_a64 = axiom::debug_map::inspect_debug_binary(&a64_bin).expect("inspect a64 AXDBG01");
    let helper_a64 = dmap_a64
        .functions
        .iter()
        .find(|f| f.fn_name == "helper_larger")
        .expect("helper_larger in a64 map");
    assert!(
        helper_a64.pc_start >= 0x1_0000_0400 && helper_a64.pc_end > helper_a64.pc_start,
        "expected real Mach-O virtual PC range >= 0x100000400: {helper_a64:?}"
    );
    assert!(
        helper_a64.start_line == 5 && helper_a64.end_line >= 12,
        "expected accurate AST line span: {helper_a64:?}"
    );
    let (resolved_fn, resolved_line) =
        axiom::debug_map::resolve_pc_to_source(&dmap_a64, helper_a64.pc_start + 4)
            .expect("resolve real ARM64 PC");
    assert_eq!(resolved_fn.fn_name, "helper_larger");
    assert!(resolved_line >= 5 && resolved_line <= helper_a64.end_line);

    let x64_bin = dir.join("prog_x64");
    let build_x64 = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args([
            "build",
            src_path.to_str().unwrap(),
            "--target",
            "x86_64-fast",
            "--debug",
            "-o",
            x64_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(build_x64.status.success(), "{build_x64:?}");
    let dmap_x64 = axiom::debug_map::inspect_debug_binary(&x64_bin).expect("inspect x64 AXDBG01");
    let helper_x64 = dmap_x64
        .functions
        .iter()
        .find(|f| f.fn_name == "helper_larger")
        .expect("helper_larger in x64 map");
    assert!(
        helper_x64.pc_start >= 0x40_0078 && helper_x64.pc_end > helper_x64.pc_start,
        "expected real ELF64 virtual PC range >= 0x400078: {helper_x64:?}"
    );

    // 2. Native LLVM --debug (real DWARF metadata + clang -g + executable runs cleanly!)
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm_bin = dir.join("prog_llvm_dbg");
        let build_llvm = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .args([
                "build",
                src_path.to_str().unwrap(),
                "--debug",
                "--emit-llvm",
                "-o",
                llvm_bin.to_str().unwrap(),
                "--run",
            ])
            .output()
            .unwrap();
        assert!(build_llvm.status.success(), "{build_llvm:?}");
        let stdout = String::from_utf8(build_llvm.stdout).unwrap();
        assert!(
            stdout.contains("(DWARF -g)") && stdout.trim_end().ends_with("[Axiom Native] 115"),
            "{stdout}"
        );
        let ll = fs::read_to_string(llvm_bin.with_extension("ll")).unwrap();
        assert!(
            ll.contains("!DICompileUnit")
                && ll.contains("!DISubprogram(name: \"helper_larger\"")
                && ll.contains("!DILocation(line: 5"),
            "missing DWARF metadata in emitted LLVM IR:\n{ll}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn hex_bin_octal_literals_and_chained_field_method_calls_zero_leak() {
    let src = r#"module field_chain
struct Inner { count: u64 }
impl Inner {
    fn inc(mut self, delta: u64) -> u64 {
        self.count += delta;
        self.count
    }
}
struct Outer { inner: Inner, items: Vec<u64> }
impl Outer {
    fn new() -> Outer {
        new Outer { inner: new Inner { count: 0x10 }, items: [] }
    }
    fn push_and_bump(mut self, x: u64) -> u64 {
        self.items.push(x & 0xFF);
        self.inner.inc(self.items.len())
    }
}
fn work() -> u64 {
    let mask: u64 = 0x00_FF;
    let bits: u64 = 0b1010_0101;
    let oct: u64 = 0o77;
    let mut o = Outer.new();
    let r1 = o.push_and_bump(bits);
    let r2 = o.push_and_bump(oct);
    let tmp_len = Bytes.from_str("axiom").len();
    // 255 + 165 + 63 + 17 + 19 + 5 = 524
    mask + bits + oct + r1 + r2 + tmp_len
}
fn main() -> u64 uses { Console, Mem } {
    let live0 = Mem.live_allocs();
    let res = work();
    let live1 = Mem.live_allocs();
    Console.print("chain", res, "live", live1 - live0);
    res
}
"#;
    let interp = cli("interp-chain", src, &["run", "main.ax"], 0);
    assert!(
        interp.contains("chain 524 live 0") && interp.trim_end().ends_with("=> 524"),
        "{interp}"
    );
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let jit = cli("jit-chain", src, &["run", "main.ax", "--jit"], 0);
        assert!(
            jit.contains("chain 524 live 0") && jit.trim_end().ends_with("=> 524"),
            "{jit}"
        );
    }
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm = cli(
            "llvm-chain",
            src,
            &[
                "build", "main.ax", "--target", "native", "-o", "./prog", "--run",
            ],
            0,
        );
        assert!(
            llvm.contains("chain 524 live 0") && llvm.trim_end().ends_with("[Axiom Native] 524"),
            "{llvm}"
        );
    }

    // Immutability check on field method call inside read-only `self`
    let bad = cli(
        "immut-field-method",
        r#"module bad
struct BoxVec { data: Vec<u64> }
impl BoxVec {
    fn bad_push(self, x: u64) {
        self.data.push(x);
    }
}
"#,
        &["check", "main.ax"],
        2,
    );
    assert!(
        bad.contains("[IMMUTABLE_MUTATION]"),
        "expected IMMUTABLE_MUTATION on self.data.push in non-mut self method: {bad}"
    );
}

#[test]
fn virtual_fs_hal_and_jit_sim_and_jit_test_runner() {
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        // 1. Virtual Fs HAL under --jit --seed writes/reads in-memory path with ZERO host disk I/O
        let vfs_path = "/axiom_virtual_dst_only_never_on_disk/state.txt";
        assert!(!Path::new(vfs_path).exists());
        let fs_src = format!(
            r#"module vfs_dst
fn main() -> u64 uses {{ Fs }} {{
    let ok: bool = Fs.write_text("{vfs_path}", "deterministic");
    let got: str = sanitize(Fs.read_text("{vfs_path}").unwrap_or(""));
    if ok && got == "deterministic" {{ 42 }} else {{ 0 }}
}}
"#
        );
        let out = cli(
            "vfs-jit",
            &fs_src,
            &["run", "main.ax", "--jit", "--seed", "0x2026"],
            0,
        );
        assert!(out.trim_end().ends_with("=> 42"), "{out}");
        assert!(
            !Path::new(vfs_path).exists(),
            "virtual Fs HAL must never touch host filesystem"
        );

        // 2. `axiom sim --jit` passes valid contracts and catches + shrinks failing contracts
        let sim_ok_src = r#"module sim_jit_ok
fn double_safe(x: u64) -> u64
    requires { x <= 10000 }
    ensures |res| { res == x * 2 }
{
    x + x
}
"#;
        let sim_ok = cli(
            "sim-jit-ok",
            sim_ok_src,
            &["sim", "main.ax", "--jit", "--seeds", "400"],
            0,
        );
        assert!(sim_ok.contains("Sim-Verified"), "{sim_ok}");

        let sim_bad_src = r#"module sim_jit_bad
fn buggy_cap(x: u64) -> u64
    requires { x <= 1000 }
    ensures |res| { res <= 50 }
{
    if x == 77 { 99 } else { 10 }
}
"#;
        let sim_bad = cli(
            "sim-jit-bad",
            sim_bad_src,
            &["sim", "main.ax", "--jit", "--seeds", "5000"],
            2,
        );
        assert!(
            sim_bad.contains("Sim-Failed") && sim_bad.contains("buggy_cap"),
            "{sim_bad}"
        );

        // 3. `axiom test --jit` executes tests natively and reports failing assertions without aborting
        let test_src = r#"module test_jit_mod
fn square(x: u64) -> u64 { x * x }
test "squares_pass" {
    assert_eq(square(7), 49);
    assert(square(0x10) == 256);
}
"#;
        let tout = cli("test-jit-ok", test_src, &["test", "main.ax", "--jit"], 0);
        assert!(
            tout.contains("[JIT] ... ok") && tout.contains("1 passed; 0 failed"),
            "{tout}"
        );

        let test_fail_src = r#"module test_jit_fail
test "bad_assert" {
    assert_eq(1 + 1, 3);
}
"#;
        let tfail = cli(
            "test-jit-fail",
            test_fail_src,
            &["test", "main.ax", "--jit"],
            1,
        );
        assert!(
            tfail.contains("FAILED") && tfail.contains("0 passed; 1 failed"),
            "{tfail}"
        );
    }
}

fn check_drop(body: &str) -> String {
    let source = format!(
        "module drop_ffi
        extern fn free(p: Ptr);
        struct Buffer {{ raw: Ptr }}
        impl Drop for Buffer {{ {body} }}"
    );
    cli("check-drop", &source, &["check", "main.ax"], 2)
}

#[test]
fn drop_rejects_take_self_and_integer_pointers() {
    let signature = check_drop("fn drop(take self) uses { Ffi } { free(self.raw); }");
    assert!(signature.contains("[INVALID_DROP_IMPL]"), "{signature}");
    let pointer = check_drop("fn drop(self) uses { Ffi } { free(42); }");
    assert!(
        pointer.contains("[FFI_ARG_TYPE]") && pointer.contains("expects Ptr, got u64"),
        "{pointer}"
    );
}

#[test]
fn pure_axiom_json_scanner_and_virtual_net_hal_zero_sockets() {
    let json_src = r#"module pure_json_net

fn main() -> u64 uses { Net } {
    let payload: str = "{\"note\":\"fake \\\"port\\\": 999\", \"user\": \"ada\", \"port\": 8443}";
    let has_port: bool = Json.has_key(payload, "port");
    let has_missing: bool = Json.has_key(payload, "nope");
    let port_num: u64 = sanitize(Json.get_u64(payload, "port"));
    let user: str = sanitize(Json.get_str(payload, "user"));
    let vport: u64 = Net.http_serve(0, payload);
    let body: str = sanitize(Net.http_get("127.0.0.1", vport, "/api/info"));
    let remote_port: u64 = sanitize(Json.get_u64(body, "port"));
    if has_port && !has_missing && user == "ada" && port_num == 8443 && remote_port == 8443 {
        vport + port_num
    } else {
        0
    }
}
"#;
    let m = axiom::parser::parse_module(json_src).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    // Run native JIT under VirtualHalGuard: zero real TCP sockets opened, deterministic virtual port 18080!
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let guard = axiom::jit_rt::VirtualHalGuard::enter(0xBEEF);
        let res = axiom::codegen_x86_64::jit_run_native(&m).unwrap();
        // vport (18080) + port_num (8443) = 26523
        assert_eq!(res.value, axiom::codegen_arm64::JitValue::U64(26523));

        // Inject deterministic network drop fault: Net.http_get returns "" -> branch returns 0!
        guard.inject_net_fault(true);
        let res_fault = axiom::codegen_x86_64::jit_run_native(&m).unwrap();
        assert_eq!(res_fault.value, axiom::codegen_arm64::JitValue::U64(0));
        guard.inject_net_fault(false);
    }

    // Verify pure-Axiom Json scanner (without Net) matches across Interpreter, JIT, and LLVM!
    let pure_json_only = r#"module pure_json_only

fn main() -> u64 {
    let raw: str = "{\"quoted\":\"\\\"id\\\": 1\", \"name\": \"grace\", \"id\": 4242}";
    let ok_has: bool = Json.has_key(raw, "id") && !Json.has_key(raw, "ghost");
    let id: u64 = sanitize(Json.get_u64(raw, "id"));
    let name: str = sanitize(Json.get_str(raw, "name"));
    if ok_has && name == "grace" { id } else { 0 }
}
"#;
    let pm = axiom::parser::parse_module(pure_json_only).unwrap();
    let mut interp = axiom::runtime::Interpreter::new(&pm, 0);
    assert_eq!(
        interp.call_fn("main", &mut []).unwrap(),
        axiom::runtime::interpreter::Value::U64(4242)
    );
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm_out = cli(
            "pure-json-llvm",
            pure_json_only,
            &[
                "build",
                "main.ax",
                "--target",
                "native",
                "-o",
                "./program",
                "--run",
            ],
            0,
        );
        assert!(
            llvm_out.trim_end().ends_with("[Axiom Native] 4242"),
            "{llvm_out}"
        );
    }
}

#[test]
fn pure_axiom_http_and_kv_stdlib_execute_across_interpreter_jit_llvm_and_wasm() {
    let src = r#"module pure_http_kv

fn run_http_kv() -> u64 {
    let req: str = "POST /users/42/posts/7?sort=desc&limit=25 HTTP/1.1\r\nHost: edge.axiom\r\nX-Api-Version:  3 \r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
    let meth: str = Http.parse_method(req);
    let path: str = Http.parse_path(req);
    let limit: u64 = Http.parse_query(req, "limit").parse_u64().unwrap_or(0);
    let ver: u64 = Http.parse_header(req, "x-api-version").parse_u64().unwrap_or(0);
    let body: str = Http.parse_body(req);
    let matched: bool = Http.match_route("/users/:uid/posts/:pid", path)
        && !Http.match_route("/users/:uid/comments", path);
    let uid: u64 = Http.route_param("/users/:uid/posts/:pid", path, "uid").parse_u64().unwrap_or(0);
    let pid: u64 = Http.route_param("/users/:uid/posts/:pid", path, "pid").parse_u64().unwrap_or(0);
    let resp: str = Http.response("200 OK", "application/json", body);
    let resp_ok: u64 = if resp.starts_with("HTTP/1.1 200 OK\r\n")
        && resp.contains("Content-Length: 11\r\n")
        && resp.ends_with("\r\n\r\n{\"ok\":true}")
    {
        1000
    } else {
        0
    };

    let mut kv = KvStore.new();
    kv.set("method", meth);
    kv.set("host", Http.parse_header(req, "HOST"));
    kv.set_u64("hits", 10);
    let after_incr: u64 = kv.incr("hits", 5);
    let fallback_ok: u64 = if kv.get_or("missing", "none") == "none"
        && kv.get("method") == "POST"
        && kv.get("host") == "edge.axiom"
    {
        100
    } else {
        0
    };
    let rm_ok: u64 = if kv.remove("host") && !kv.has("host") && kv.len() == 2 {
        10
    } else {
        0
    };
    let match_ok: u64 = if matched { 1 } else { 0 };
    resp_ok + fallback_ok + rm_ok + match_ok + uid + pid + limit + ver + after_incr + kv.get_u64("hits")
}

fn main() -> u64 {
    run_http_kv()
}
"#;
    // Expected sum:
    // resp_ok(1000) + fallback_ok(100) + rm_ok(10) + match_ok(1)
    // + uid(42) + pid(7) + limit(25) + ver(3) + after_incr(15) + get_u64(15) = 1218
    let m = axiom::parser::parse_module(src).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    // 1. Interpreter
    let mut interp = axiom::runtime::Interpreter::new(&m, 0);
    assert_eq!(
        interp.call_fn("main", &mut []).unwrap(),
        axiom::runtime::interpreter::Value::U64(1218)
    );

    // 2. Native JIT (with leak check wrapper!)
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let leak_src = format!(
            "{src}\nfn check_zero_leak() -> u64 uses {{ Mem }} {{\n    let l0: u64 = Mem.live_allocs();\n    let r: u64 = run_http_kv();\n    let l1: u64 = Mem.live_allocs();\n    let bonus: u64 = if l1 == l0 {{ 5000 }} else {{ 0 }};\n    r + bonus\n}}\n"
        );
        let lm = axiom::parser::parse_module(&leak_src).unwrap();
        let res = axiom::codegen_x86_64::jit_run_native(&lm).unwrap();
        assert_eq!(res.value, axiom::codegen_arm64::JitValue::U64(1218));
        // Also verify check_zero_leak via main override:
        let leak_main = leak_src.replace(
            "fn main() -> u64 {\n    run_http_kv()\n}",
            "fn main() -> u64 uses { Mem } {\n    check_zero_leak()\n}",
        );
        let lm2 = axiom::parser::parse_module(&leak_main).unwrap();
        let res2 = axiom::codegen_x86_64::jit_run_native(&lm2).unwrap();
        assert_eq!(
            res2.value,
            axiom::codegen_arm64::JitValue::U64(6218),
            "KvStore recursive drop glue must leave 0 live allocs"
        );
    }

    // 3. LLVM Native
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm_out = cli(
            "pure-http-kv-llvm",
            src,
            &[
                "build",
                "main.ax",
                "--target",
                "native",
                "-o",
                "./program",
                "--run",
            ],
            0,
        );
        assert!(
            llvm_out.trim_end().ends_with("[Axiom Native] 1218"),
            "{llvm_out}"
        );
    }

    // 4. WebAssembly (V8 execution — pure Axiom Http + KvStore with zero C FFI!)
    let wasm = axiom::codegen_wasm::emit_wasm_module(&m, &std::collections::BTreeMap::new())
        .expect("emit wasm for pure Http + KvStore");
    assert!(wasm.exported_fns.contains(&"main".to_string()));
    if Command::new("node").arg("--version").output().is_ok() {
        let dir = std::env::temp_dir().join(format!("axiom-pure-http-kv-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("http_kv.wasm");
        fs::write(&wasm_path, &wasm.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  console.log(instance.exports.main().toString());
}});"#,
            wasm_path.to_str().unwrap()
        );
        let out = Command::new("node").args(["-e", &js]).output().unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "V8 exec failed for pure Http + KvStore: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1218");
    }

    // 5. Verify KvCache pure-Axiom metadata helpers (`capacity`, `head_dim`, `remaining`, `is_full`)
    let kv_meta_src = r#"module kv_meta
fn main() -> u64 {
    let kv = KvCache.new(8, 16);
    let cap: u64 = kv.capacity();
    let dim: u64 = kv.head_dim();
    let rem: u64 = kv.remaining();
    let full: u64 = if kv.is_full() { 1 } else { 0 };
    cap * 100 + dim * 10 + rem + full
}
"#;
    let km = axiom::parser::parse_module(kv_meta_src).unwrap();
    let mut ki = axiom::runtime::Interpreter::new(&km, 0);
    // 8*100 + 16*10 + 8 + 0 = 968
    assert_eq!(
        ki.call_fn("main", &mut []).unwrap(),
        axiom::runtime::interpreter::Value::U64(968)
    );
}

#[test]
fn pure_axiom_json_obj_and_bytes_codecs_execute_across_interpreter_jit_llvm_and_wasm() {
    let src = r#"module pure_json_bytes

fn run_json_bytes() -> u64 {
    let payload: str = "{\"name\":\"ada \\\"lovelace\\\"\",\"age\":36,\"active\":true,\"nested\":[1,2,{\"k\":3}],\"empty\":null}";
    let valid_ok: u64 = if Json.is_valid(payload)
        && !Json.is_valid("{\"bad\":01}")
        && !Json.is_valid("{\"unterminated")
        && !Json.is_valid("{\"x\":1} trailing")
    {
        1000
    } else {
        0
    };

    let mut obj = Json.parse_obj(payload);
    let parse_ok: u64 = if obj.is_valid()
        && obj.len() == 5
        && obj.has("name")
        && obj.kind("name") == 2
        && obj.kind("age") == 1
        && obj.kind("active") == 3
        && obj.kind("empty") == 4
        && obj.kind("nested") == 5
        && obj.get_str("name") == "ada \"lovelace\""
        && obj.get_bool("active")
    {
        100
    } else {
        0
    };
    let age: u64 = obj.get_u64("age");

    // Mutate + roundtrip serialize & re-parse
    obj.set_u64("age", 42);
    obj.set_str("lang", "axiom");
    let ser: str = obj.to_json();
    let reparsed = Json.parse_obj(ser);
    let rt_ok: u64 = if reparsed.is_valid()
        && reparsed.get_u64("age") == 42
        && reparsed.get_str("lang") == "axiom"
        && reparsed.get_str("name") == "ada \"lovelace\""
        && reparsed.get_bool("active")
    {
        50
    } else {
        0
    };

    // Pure-Axiom Bytes LE/BE integer + Hex + Base64 codecs
    let mut b = Bytes.new();
    b.push_u16_le(0x1234);
    b.push_u16_be(0xABCD);
    b.push_u32_le(0x11223344);
    b.push_u32_be(0x55667788);
    b.push_u64_le(0x0102030405060708);
    b.push_u64_be(0x0807060504030201);
    let int_ok: u64 = if b.len() == 28
        && b.read_u16_le(0).unwrap_or(0) == 0x1234
        && b.read_u16_be(2).unwrap_or(0) == 0xABCD
        && b.read_u32_le(4).unwrap_or(0) == 0x11223344
        && b.read_u32_be(8).unwrap_or(0) == 0x55667788
        && b.read_u64_le(12).unwrap_or(0) == 0x0102030405060708
        && b.read_u64_be(20).unwrap_or(0) == 0x0807060504030201
    {
        20
    } else {
        0
    };

    let msg = Bytes.from_str("Axiom!");
    let hex_s: str = msg.to_hex();
    let from_h = Bytes.from_hex(hex_s);
    let b64_s: str = msg.to_base64();
    let from_b = Bytes.from_base64(b64_s);
    let b1 = Bytes.from_str("A");
    let b2 = Bytes.from_str("AB");
    let codec_ok: u64 = if hex_s == "4178696f6d21"
        && from_h.eq(msg)
        && b64_s == "QXhpb20h"
        && from_b.eq(msg)
        && b1.to_base64() == "QQ=="
        && Bytes.from_base64("QQ==").eq(b1)
        && b2.to_base64() == "QUI="
        && Bytes.from_base64("QUI=").eq(b2)
    {
        10
    } else {
        0
    };

    // 1000 + 100 + 36 + 50 + 20 + 10 = 1216
    valid_ok + parse_ok + age + rt_ok + int_ok + codec_ok
}

fn main() -> u64 {
    run_json_bytes()
}
"#;
    let m = axiom::parser::parse_module(src).unwrap();
    let check = axiom::check::check_module(&m);
    assert!(!check.has_errors(), "{:?}", check.diagnostics);

    // 1. Interpreter
    let mut interp = axiom::runtime::Interpreter::new(&m, 0);
    assert_eq!(
        interp.call_fn("main", &mut []).unwrap(),
        axiom::runtime::interpreter::Value::U64(1216)
    );

    // 2. Native JIT (with 0-leak check on JsonObj + Bytes recursive drop glue!)
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let leak_src = src.replace(
            "fn main() -> u64 {\n    run_json_bytes()\n}",
            "fn main() -> u64 uses { Mem } {\n    let l0: u64 = Mem.live_allocs();\n    let r: u64 = run_json_bytes();\n    let l1: u64 = Mem.live_allocs();\n    if l1 == l0 { r + 5000 } else { r }\n}",
        );
        let lm = axiom::parser::parse_module(&leak_src).unwrap();
        let res = axiom::codegen_x86_64::jit_run_native(&lm).unwrap();
        assert_eq!(
            res.value,
            axiom::codegen_arm64::JitValue::U64(6216),
            "pure-Axiom JsonObj + Bytes recursive drop glue must leave 0 live allocs"
        );
    }

    // 3. LLVM Native
    if Path::new("/opt/homebrew/opt/llvm/bin/clang").is_file()
        || Command::new("clang").arg("--version").output().is_ok()
    {
        let llvm_out = cli(
            "pure-json-bytes-llvm",
            src,
            &[
                "build",
                "main.ax",
                "--target",
                "native",
                "-o",
                "./program",
                "--run",
            ],
            0,
        );
        assert!(
            llvm_out.trim_end().ends_with("[Axiom Native] 1216"),
            "{llvm_out}"
        );
    }

    // 4. WebAssembly (V8 execution — pure Axiom JsonObj + Bytes codecs, zero C FFI!)
    let wasm = axiom::codegen_wasm::emit_wasm_module(&m, &std::collections::BTreeMap::new())
        .expect("emit wasm for pure JsonObj + Bytes");
    assert!(wasm.exported_fns.contains(&"main".to_string()));
    if Command::new("node").arg("--version").output().is_ok() {
        let dir =
            std::env::temp_dir().join(format!("axiom-pure-json-bytes-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("json_bytes.wasm");
        fs::write(&wasm_path, &wasm.bytes).unwrap();
        let js = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({:?});
const imports = {{ env: {{ rpc_call: () => 0n, clock_now: () => 1n }} }};
WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{
  console.log(instance.exports.main().toString());
}});"#,
            wasm_path.to_str().unwrap()
        );
        let out = Command::new("node").args(["-e", &js]).output().unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "V8 exec failed for pure JsonObj + Bytes: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1216");
    }
}

#[test]
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
fn jit_test_entry_survives_custom_effect_specialization() {
    let source = r#"module demo
        effect Log { fn put(x: u64) -> u64; }
        fn calc(x: u64) -> u64 uses { Log } { Log.put(x) + 1 }
        test "handled" { assert((handle calc(4) with Log { put(x) => x }) == 5); }
    "#;
    let output = cli("test-jit-effect", source, &["test", "main.ax", "--jit"], 0);
    assert!(output.contains("test \"handled\" [JIT] ... ok"), "{output}");
}
