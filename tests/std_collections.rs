#[path = "support/engines.rs"]
mod engines;
mod support;

// Each failure returns a distinct code so the same program can diagnose every backend.
const SOURCE: &str = r#"pure module collection_checks
import std_collections;

fn numbers() -> u64 {
    let mut s = U64Set.new();
    if s.len() != 0 || s.contains(0) || s.remove(0) { return 1; }
    if !s.insert(0) || s.insert(0) || !s.contains(0) { return 2; }
    if !s.insert(18446744073709551615) || s.len() != 2 { return 3; }
    if !s.remove(0) || s.remove(0) || s.contains(0) { return 4; }
    if !s.contains(18446744073709551615) || s.len() != 1 { return 5; }
    if !s.insert(0) || s.len() != 2 { return 6; }
    0
}

fn strings() -> u64 {
    let mut s = StrSet.new();
    if s.len() != 0 || s.contains("") || s.remove("") { return 11; }
    if !s.insert("") || !s.insert("axiom") { return 12; }
    if s.insert(Str.concat("ax", "iom")) || s.len() != 2 { return 13; }
    if !s.contains(Str.concat("axi", "om")) || s.contains("ax") { return 14; }
    if !s.remove(Str.concat("a", "xiom")) || s.remove("axiom") { return 15; }
    if s.contains("axiom") || !s.contains("") || s.len() != 1 { return 16; }
    if !s.insert("axiom") || s.len() != 2 { return 17; }
    0
}

fn wrapped_deque() -> u64 {
    let mut q = Deque.new();
    if q.pop_front().is_some() || q.pop_back().is_some() || q.len() != 0 { return 21; }
    q.push_back(1);
    q.push_back(2);
    q.push_back(3);
    q.push_back(4);
    if q.pop_front().unwrap_or(99) != 1 { return 22; }
    q.push_back(5);
    q.push_front(0);
    if q.len() != 5 || q.pop_back().unwrap_or(99) != 5 { return 23; }
    if q.pop_front().unwrap_or(99) != 0 { return 24; }
    if q.pop_front().unwrap_or(99) != 2 { return 25; }
    if q.pop_back().unwrap_or(99) != 4 { return 26; }
    if q.pop_back().unwrap_or(99) != 3 || q.len() != 0 { return 27; }
    if q.pop_front().is_some() || q.pop_back().is_some() { return 28; }
    q.push_front(7);
    if q.pop_back().unwrap_or(99) != 7 { return 29; }
    0
}

fn heap_order() -> u64 {
    let mut h = MinHeap.new();
    if h.pop().is_some() || h.peek().is_some() || h.len() != 0 { return 31; }
    h.push(8);
    h.push(3);
    h.push(18446744073709551615);
    h.push(0);
    h.push(3);
    h.push(1);
    if h.peek().unwrap_or(99) != 0 || h.len() != 6 { return 32; }
    if h.pop().unwrap_or(99) != 0 || h.peek().unwrap_or(99) != 1 { return 33; }
    if h.pop().unwrap_or(99) != 1 { return 34; }
    if h.pop().unwrap_or(99) != 3 || h.len() != 3 { return 35; }
    if h.pop().unwrap_or(99) != 3 { return 36; }
    if h.pop().unwrap_or(99) != 8 { return 37; }
    if h.pop().unwrap_or(99) != 18446744073709551615 { return 38; }
    if h.peek().is_some() || h.pop().is_some() || h.len() != 0 { return 39; }
    0
}

fn search() -> u64 {
    let mut v = Vec<u64>.new();
    if std_collections::binary_search(v, 1).is_some() { return 51; }
    v.push(1);
    v.push(5);
    v.push(5);
    v.push(5);
    v.push(18446744073709551615);
    if std_collections::binary_search(v, 1).unwrap_or(99) != 0 { return 52; }
    if std_collections::binary_search(v, 5).unwrap_or(99) != 1 { return 53; }
    if std_collections::binary_search(v, 18446744073709551615).unwrap_or(99) != 4 { return 54; }
    if std_collections::binary_search(v, 0).is_some() { return 55; }
    if std_collections::binary_search(v, 6).is_some() { return 56; }
    42
}

fn main() -> u64 {
    let a = numbers();
    if a != 0 { return a; }
    let b = strings();
    if b != 0 { return b; }
    let c = wrapped_deque();
    if c != 0 { return c; }
    let d = heap_order();
    if d != 0 { return d; }
    search()
}
"#;

#[test]
fn collections_interpreter_and_jit() {
    engines::runs(SOURCE, engines::ENGINES, "42");
}

#[test]
fn collections_llvm() {
    let args = ["build", "--target", "native", "-o", "./prog", "--run"];
    engines::runs(SOURCE, &[&args], "42");
}

#[test]
fn collections_wasm() {
    let target = std::env::temp_dir().join(format!("ax-collections-{}.wasm", std::process::id()));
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
            const env = { rpc_call: () => 0n, clock_now: () => 0n, console_i64() {} };
            const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), { env });
            const result = require('node:vm').runInNewContext(
                'instance.exports.main()', { instance }, { timeout: 5000 }
            );
            require('node:assert/strict').equal(result, 42n);
        "#,
        ])
        .arg(&target)
        .output();
    std::fs::remove_file(target).unwrap();
    let output = result.expect("Node.js is required to execute Wasm");
    assert!(output.status.success(), "{output:?}");
}
