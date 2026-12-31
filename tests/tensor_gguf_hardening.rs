#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]

use crate::support;

use std::fs;

fn check(source: &str) {
    let (out, err) = support::cli(source, &["run", "--jit"], 0);
    assert_eq!(
        out.rsplit_once("=> ").map(|(_, value)| value.trim()),
        Some("0"),
        "{source}\n{out}{err}"
    );
}

#[test]
fn oversized_allocations_fault_before_returning_a_handle() {
    for body in [
        "let t = Tensor.zeros(4611686018427387904, 4); t.rows()",
        "let t = Tensor.fill(4611686018427387904, 1, 1.0); t.rows()",
        "let c = KvCache.new(4611686018427387904, 4); c.len()",
        "let a = 18446744073709551615; let t = Tensor.zeros(a, a); t.rows()",
    ] {
        let source = format!("module sizes\nimport std_kv;\nfn main() -> u64 {{ {body} }}");
        for (args, fault) in [
            (&["run"][..], "runtime error: arithmetic overflow"),
            (&["run", "--jit"], "JIT error: arithmetic overflow"),
        ] {
            let (out, err) = support::cli(&source, args, 1);
            assert!(format!("{out}{err}").contains(fault), "{body}: {out}{err}");
        }
    }
}

#[test]
fn the_interpreter_pays_for_the_elements_of_a_tensor_before_it_makes_them() {
    for body in [
        "Tensor.fill(1099511627776, 2, 1.0).rows()",
        "let l = Tensor.zeros(1000000, 1); let r = Tensor.zeros(1, 1000000); l.matmul(r).rows()",
    ] {
        let source = format!("module elements\nfn main() -> u64 {{ {body} }}");
        let (out, err) = support::cli(&source, &["run"], 3);
        assert!(
            format!("{out}{err}").contains("step fuel exhausted"),
            "{body}: {out}{err}"
        );
    }
}

/// What a program with `show` prints on `run` and on `run --jit`, which is the same. It frees all
/// that `body` made.
fn printed(body: &str) -> String {
    let source = format!(
        r#"module shown
import std_gguf;
import std_kv;
fn show(t: Tensor) uses {{ Console }} {{
    Console.print("size", t.rows(), t.cols());
    for r in 0..t.rows() {{ for c in 0..t.cols() {{ Console.print(t.get(r, c)); }} }}
}}
fn work() uses {{ Console, Fs }} {{ {body} }}
fn main() -> u64 uses {{ Console, Fs, Mem }} {{
    let before = Mem.live_allocs();
    work();
    Mem.live_allocs() - before
}}"#
    );
    let [interpreter, jit] = [&["run"][..], &["run", "--jit"]].map(|args| {
        let (out, _) = support::cli(&source, args, 0);
        let (lines, result) = out.trim_end().rsplit_once('\n').unwrap();
        assert!(result.ends_with("=> 0"), "{args:?}: {body}\n{out}");
        lines.to_string()
    });
    assert_eq!(interpreter, jit, "{body}");
    jit
}

/// Each round is one call with a large copy.
#[test]
fn the_interpreter_pays_for_the_copies_in_archives_caches_and_files() {
    for (start, round) in [
        ("", r#"g.add_tensor("a", t);"#),
        (
            "let q = Tensor.zeros(1000, 256).quantize_q4();",
            r#"g.add_q4_tensor("a", q);"#,
        ),
        (
            r#"g.add_tensor("a", t);"#,
            r#"assert(g.get_tensor("a").rows() == 1000);"#,
        ),
        ("", "let c = KvCache.new(1000, 250); assert(c.len() == 0);"),
        ("let mut c = KvCache.new(1000, 250);", "c.append(t, t);"),
        (r#"g.add_tensor("a", t);"#, r#"assert(g.save("w.gguf"));"#),
        (
            r#"t.save_gguf("w.gguf");"#,
            r#"assert(Gguf.open("w.gguf").count() == 1);"#,
        ),
        (
            r#"t.save_gguf("w.gguf");"#,
            r#"assert(Tensor.load_gguf("w.gguf").rows() == 1000);"#,
        ),
        (
            r#"Out.reset(); for i in 0..100000 { Out.str("0123456789"); }"#,
            r#"assert(Out.write_file("w.txt"));"#,
        ),
    ] {
        let source = format!(
            r#"module copies
import std_gguf;
import std_kv;
fn main() uses {{ Fs, Io, Out }} {{
    let mut g = Gguf.new(); let t = Tensor.zeros(1000, 250); {start}
    for _i in 0..60 {{ {round} }}
}}
test "copies" {{ main(); }}"#
        );
        let (out, err) = support::cli(&source, &["run"], 3);
        assert!(err.contains("step fuel exhausted"), "{round}: {out}{err}");
        let (out, _) = support::cli(&source, &["test"], 1);
        let undecided = r#"? test "copies" ... INCONCLUSIVE: deterministic step fuel exhausted"#;
        assert!(out.contains(undecided), "{round}: {out}");
    }
}

#[test]
fn tensors_have_the_same_values_in_the_interpreter_and_the_jit() {
    let ab = "let mut a = Tensor.arange(2, 3); let b = Tensor.fill(3, 2, 0.5);";
    let products = printed(&format!("{ab} show(a.matmul(b)); show(a.transpose());"));
    assert_eq!(
        products,
        "size 2 2\n1.5\n1.5\n6\n6\nsize 3 2\n0\n3\n1\n4\n2\n5"
    );
    for body in [
        "show(a.gelu()); show(a.silu()); show(a.softmax()); show(a.rmsnorm()); show(a.rope(3));",
        "show(a.matmul(b).transpose().gelu().add(a.matmul(b)));
         Console.print(a.sum(), a.argmax(), a.mse_loss(a.gelu()));",
        "let g = a.backward_mse(a.gelu()); a.sgd_step(g, 0.5); show(a); show(a.linear_backward_w(g));",
        "let mut q = Tensor.arange(2, 32).quantize_q4(); let x = Tensor.fill(1, 32, 0.25);
         show(q.matmul_q4(x)); q.set(0, 1, 7.0); show(q.matmul_q4(x));",
        // These shapes do not fit.
        "show(a.matmul(a)); show(a.add(b)); show(a.backward_mse(b));",
        "arena { show(a.matmul(b)); } show(a);",
    ] {
        printed(&format!("{ab} {body}"));
    }
}

#[test]
fn an_archive_and_a_cache_give_the_same_tensors_in_the_interpreter_and_the_jit() {
    let archive = printed(
        r#"let mut g = Gguf.new();
        g.add_tensor("w", Tensor.arange(2, 3));
        g.add_q4_tensor("q", Tensor.arange(1, 32).quantize_q4());
        Console.print(g.save("w.gguf"));
        let saved = Gguf.open("w.gguf");
        show(saved.get_tensor("w").matmul(Tensor.fill(3, 1, 1.0)));
        show(saved.get_tensor("q"));
        show(Tensor.load_gguf("w.gguf"));
        show(saved.get_tensor("none"));"#,
    );
    assert!(
        archive.starts_with("true\nsize 2 1\n3\n12\nsize 1 32\n"),
        "{archive}"
    );
    assert!(
        archive.ends_with("size 2 3\n0\n1\n2\n3\n4\n5\nsize 0 0"),
        "{archive}"
    );
    let cache = printed(
        "let mut c = KvCache.new(2, 2);
         let v = Tensor.arange(1, 2);
         for i in 0..3 { c.append(Tensor.fill(1, 2, 1.0), v); }
         Console.print(c.len());
         show(c.attend(Tensor.fill(1, 2, 1.0)));",
    );
    // Equal keys have equal weights, so the result is the mean of equal values.
    assert_eq!(cache, "2\nsize 1 2\n0\n1");
}

#[test]
fn q4_products_and_archives_reflect_set() {
    check(
        r#"module updated
import std_gguf;
fn main() -> u64 uses { Fs } {
    let mut q = Tensor.fill(1, 32, 1.0).quantize_q4();
    q.set(0, 0, 100.0);
    let mut g = Gguf.new();
    g.add_q4_tensor("w", q);
    let x = Tensor.fill(1, 32, 1.0);
    if q.get(0, 0) != 100.0 { return 1; }
    if q.matmul_q4(x).get(0, 0) <= 100.0 { return 2; }
    if g.get_tensor("w").matmul_q4(x).get(0, 0) <= 100.0 { return 3; }
    if !g.save("weights.gguf") { return 4; }
    let saved = Gguf.open("weights.gguf");
    let value = saved.get_tensor("w").get(0, 0);
    if value > 99.0 && value < 101.0 { 0 } else { 5 }
}"#,
    );
}

#[test]
fn q4_products_reflect_sgd() {
    check(
        r#"module trained
fn main() -> u64 {
    let mut q = Tensor.fill(1, 32, 1.0).quantize_q4();
    let ones = Tensor.fill(1, 32, 1.0);
    q.sgd_step(ones, 0.5);
    let value = q.get(0, 0);
    let product = q.matmul_q4(ones).get(0, 0);
    if value > 0.49 && value < 0.51 && product > 15.9 && product < 16.1 { 0 } else { 1 }
}"#,
    );
}

#[test]
fn unquantized_matmul_q4_has_zero_live_allocation_delta() {
    // Keep both inputs live across both samples of the process-wide counter.
    check(
        r#"module products
fn main() -> u64 uses { Mem } {
    let w = Tensor.fill(4, 32, 1.0);
    let x = Tensor.fill(1, 32, 1.0);
    let before = Mem.live_allocs();
    for i in 0..1000 {
        let z = w.matmul_q4(x);
        if z.get(0, 0) < 31.9 { return 1; }
    }
    let after = Mem.live_allocs();
    if w.rows() != 4 || x.rows() != 1 { return 2; }
    after - before
}"#,
    );
}

#[test]
fn large_archive_preserves_named_tensors_and_metadata() {
    check(
        r#"module layers
import std_gguf;
fn digit(i: u64) -> str { Str.slice("0123456789", i, i + 1) }
fn name(i: u64) -> str {
    Str.concat(digit(i / 100), Str.concat(digit(i / 10 % 10), digit(i % 10)))
}
fn main() -> u64 uses { Fs } {
    let mut g = Gguf.new();
    let mut value: f64 = 1.0;
    for i in 0..320 {
        let key = name(i);
        let t = Tensor.fill(1, 2, value);
        g.add_tensor(key, t);
        g.set_meta_u64(key, i + 1);
        value = value + 1.0;
    }
    if g.count() != 320 || g.get_meta_u64("319") != 320 { return 1; }
    if g.get_tensor("319").get(0, 1) != 320.0 { return 2; }
    if !g.save("layers.gguf") { return 3; }
    let saved = Gguf.open("layers.gguf");
    if saved.count() != 320 { return 4; }
    let mut expected: f64 = 1.0;
    for i in 0..320 {
        let key = name(i);
        if saved.get_meta_u64(key) != i + 1 { return 5; }
        if saved.get_tensor(key).get(0, 1) != expected { return 6; }
        expected = expected + 1.0;
    }
    0
}"#,
    );
}

// Build one named GGUF v3 tensor independently of the runtime writer.
fn gguf(dims: &[u64], dtype: u32, metadata: &[u8], alignment: usize, data: &[u8]) -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(1u64.to_le_bytes());
    bytes.extend(u64::from(!metadata.is_empty()).to_le_bytes());
    bytes.extend(metadata);
    bytes.extend(1u64.to_le_bytes());
    bytes.push(b'w');
    bytes.extend((dims.len() as u32).to_le_bytes());
    for dim in dims {
        bytes.extend(dim.to_le_bytes());
    }
    bytes.extend(dtype.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    bytes.resize(bytes.len().next_multiple_of(alignment), 0);
    bytes.extend(data);
    bytes
}

fn check_readers(case: &str, bytes: &[u8], count: u64, size: u64, sum: f32) {
    let path = std::env::temp_dir().join(format!("axiom-{}-{case}.gguf", std::process::id()));
    fs::write(&path, bytes).unwrap();
    check(&format!(
        r#"module readers
import std_gguf;
fn main() -> u64 uses {{ Fs }} {{
    let g = Gguf.open({path:?});
    if g.count() != {count} {{ return 1; }}
    let t = g.get_tensor("w");
    if t.rows() != {size} || t.cols() != {size} || t.sum() != {sum:.1} {{ return 2; }}
    let first = Tensor.load_gguf({path:?});
    if first.rows() != {size} || first.cols() != {size} || first.sum() != {sum:.1} {{ return 3; }}
    0
}}"#
    ));
    fs::remove_file(path).unwrap();
}

#[test]
fn gguf_readers_honor_default_and_explicit_alignment() {
    let data: Vec<_> = (1..=4).flat_map(|i| (i as f32).to_le_bytes()).collect();
    check_readers("default", &gguf(&[2, 2], 0, &[], 32, &data), 1, 2, 10.0);

    let mut meta = 17u64.to_le_bytes().to_vec();
    meta.extend(b"general.alignment");
    meta.extend(4u32.to_le_bytes()); // GGUF_TYPE_UINT32
    meta.extend(256u32.to_le_bytes());
    check_readers("aligned", &gguf(&[2, 2], 0, &meta, 256, &data), 1, 2, 10.0);
}

#[test]
fn gguf_readers_reject_damaged_or_unsupported_tensors() {
    let mut array = 1u64.to_le_bytes().to_vec();
    array.push(b'a');
    array.extend(9u32.to_le_bytes()); // GGUF_TYPE_ARRAY
    array.extend(0u32.to_le_bytes()); // GGUF_TYPE_UINT8
    array.extend((1u64 << 62).to_le_bytes());
    let data: Vec<_> = (1..=8).flat_map(|i| (i as f32).to_le_bytes()).collect();
    let half = [0, 0x3c, 0, 0x40, 0, 0x42, 0, 0x44];
    for (case, bytes) in [
        ("f16", gguf(&[4, 1], 1, &[], 32, &half)),
        ("truncated", gguf(&[2, 2], 0, &[], 32, &data[..8])),
        ("rank3", gguf(&[2, 2, 2], 0, &[], 32, &data)),
        ("array", gguf(&[2, 2], 0, &array, 32, &data[..16])),
        ("q4-size", gguf(&[2, 1 << 63], 2, &[], 32, &[0; 20_000])),
    ] {
        check_readers(case, &bytes, 0, 0, 0.0);
    }
}

#[test]
fn empty_tensor_round_trips_with_weights_and_metadata() {
    check(
        r#"module empty_layer
import std_gguf;
fn main() -> u64 uses { Fs } {
    let mut g = Gguf.new();
    g.set_meta_u64("layers", 2);
    g.add_tensor("empty", Tensor.zeros(0, 4));
    g.add_tensor("weights", Tensor.fill(2, 4, 3.0));
    if !g.save("empty.gguf") { return 1; }
    let saved = Gguf.open("empty.gguf");
    if saved.count() != 2 || saved.get_meta_u64("layers") != 2 { return 2; }
    let empty = saved.get_tensor("empty");
    if empty.rows() != 0 || empty.cols() != 4 { return 3; }
    let w = saved.get_tensor("weights");
    if w.rows() != 2 || w.cols() != 4 || w.sum() != 24.0 { return 4; }
    0
}"#,
    );
}

#[test]
fn parallel_q4_updates_change_every_row_and_product() {
    check(
        r#"module parallel_weights
fn main() -> u64 uses { Task } {
    let mut q = Tensor.zeros(4096, 32).quantize_q4();
    par_for i in 0..4096 { q.set(i, 0, 2.0); }
    if q.sum() != 8192.0 { return 1; }
    let x = Tensor.fill(1, 32, 1.0);
    let product = q.matmul_q4(x);
    if product.rows() != 1 || product.cols() != 4096 { return 2; }
    for i in 0..4096 {
        let value = product.get(0, i);
        if !(value > 1.99 && value < 2.01) { return 3; }
    }
    0
}"#,
    );
}

#[test]
fn arena_tensor_load_gguf_releases_each_result() {
    check(
        r#"module arena_load
fn main() -> u64 uses { Fs, Mem } {
    let w = Tensor.fill(2, 4, 3.0);
    let saved = w.save_gguf("arena.gguf");
    let before = Mem.live_allocs();
    for i in 0..100 {
        let mut sum: f64 = 0.0;
        arena {
            let t = Tensor.load_gguf("arena.gguf");
            sum = t.sum();
        }
        if sum != 24.0 { return 1; }
        if Mem.live_allocs() != before { return 2; }
    }
    if w.sum() == 24.0 { 0 } else { 3 }
}"#,
    );
}

#[test]
fn open_large_metadata_archive_preserves_values() {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    bytes.extend(32_000u64.to_le_bytes());
    for i in 0..32_000u64 {
        let key = format!("layer.{i}");
        bytes.extend((key.len() as u64).to_le_bytes());
        bytes.extend(key.as_bytes());
        bytes.extend(10u32.to_le_bytes()); // GGUF_TYPE_UINT64
        bytes.extend((i + 1).to_le_bytes());
    }
    let path = std::env::temp_dir().join(format!("axiom-{}-metadata.gguf", std::process::id()));
    fs::write(&path, bytes).unwrap();
    check(&format!(
        r#"module metadata
import std_gguf;
fn main() -> u64 uses {{ Fs }} {{
    let g = Gguf.open({path:?});
    if g.get_meta_u64("layer.0") != 1 {{ return 1; }}
    if g.get_meta_u64("layer.16000") != 16001 {{ return 2; }}
    if g.get_meta_u64("layer.31999") != 32000 {{ return 3; }}
    0
}}"#
    ));
    fs::remove_file(path).unwrap();
}

#[test]
fn save_with_oversized_name_preserves_existing_file() {
    let path = std::env::temp_dir().join(format!("axiom-{}-keep.gguf", std::process::id()));
    let sentinel = b"existing-gguf-contents";
    fs::write(&path, sentinel).unwrap();
    let long_name = "k".repeat(4097);
    check(&format!(
        r#"module keep_existing
import std_gguf;
fn main() -> u64 uses {{ Fs }} {{
    let mut g = Gguf.new();
    g.set_meta_u64({long_name:?}, 7);
    if g.save({path:?}) {{ return 1; }}
    0
}}"#
    ));
    assert_eq!(fs::read(&path).unwrap(), sentinel);
    fs::remove_file(path).unwrap();
}
