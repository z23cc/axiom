use std::fs;
use std::path::Path;
use std::process::Command;

const RESOURCES: &str = r#"module early
struct Guard { id: u64 }
impl Drop for Guard {
    fn drop(self) uses { Console } { Console.print("released", self.id); }
}
fn consume(take g: Guard, take d: JsonDoc, early: bool) -> u64 uses { Console } {
    let router = HttpRouter.new();
    let gg = Gguf.new();
    let kv = KvCache.new(4, 4);
    let tok = Tokenizer.new();
    if early { return g.id; }
    g.id + 1
}
fn once(early: bool) -> u64 uses { Console } {
    let g = Guard { id: 20 };
    let d = Json.parse("{}");
    let v = consume(take g, take d, early);
    v
}
fn main() -> u64 uses { Console } {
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

fn check_drop(body: &str) -> String {
    let source = format!(
        "module drop_ffi
        extern fn free(p: Ptr) -> unit;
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
