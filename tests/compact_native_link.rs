#![cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use crate::support;
use crate::temp;

fn fast_size(body: &str, expected: u64) -> u64 {
    let source = format!("module compact\nfn main() -> u64 {{ {body} }}");
    let app = temp::temp_path("app");
    let (out, err) = support::cli(
        &source,
        &["build", "--fast", "-o", app.to_str().unwrap(), "--run"],
        0,
    );
    assert!(
        out.contains("built-in linker") && out.trim_end().ends_with(&format!(" {expected}")),
        "{source}\n{out}\n{err}"
    );
    app.metadata().unwrap().len()
}

#[test]
fn byte_acceleration_and_map_operations_use_the_compact_runtime() {
    let baseline = fast_size("let mut v: Vec<u64> = []; v.push(42); v[0]", 42);
    let baseline = {
        let compact = fast_size("let b = Bytes.zeroed(3); b.len()", 3);
        assert!(baseline < compact, "basic={baseline}, compact={compact}");
        #[cfg(target_os = "macos")]
        assert!(baseline + 16384 < compact);
        #[cfg(target_os = "macos")]
        assert!(compact < 128 * 1024, "compact={compact}");
        compact
    };
    // Allow one payload page for extra call sites, plus the Mach-O signature hashes.
    let allowance = if cfg!(target_os = "macos") {
        16384 + 4 * 32
    } else {
        4096
    };
    for (body, expected) in [
        ("let b = Bytes.zeroed(97); b.crc32c()", 0x69ee_bfc8),
        (
            "let b = Bytes.zeroed(97);
          let digest = b.sha256();
          if digest.len() != 32 { return 0; }
          digest.read_u64_be(0).unwrap_or(0)",
            0x136d_d1a7_d0a6_2859,
        ),
        (
            "let mut b = Bytes.zeroed(97);
          b.set(96, 255);
          let encoded = b.to_base64();
          let decoded = Bytes.from_base64(encoded);
          if encoded.len() != 132 || decoded.len() != 97 { return 0; }
          decoded.get(0) * 256 + decoded.get(96)",
            255,
        ),
        (
            "let mut m = Map<u64, u64>.with_capacity(32);
          m[7] = 40;
          let hit = m.get_or(7, 99);
          if !m.remove(7) { return 0; }
          hit + m.get_or(7, 2)",
            42,
        ),
    ] {
        let size = fast_size(body, expected);
        assert!(
            size <= baseline + allowance,
            "Vec={baseline} bytes, program={size} bytes: {body}"
        );
    }
}

#[test]
fn extra_linker_inputs_require_a_native_build_and_valid_inputs() {
    for (args, message) in [
        (
            &["build", "--fast", "--cert", "--link-lib", "curl"][..],
            "extra linker inputs",
        ),
        (
            &["build", "--target", "wasm", "--link-lib", "curl"],
            "extra linker inputs",
        ),
        (&["build", "--link-lib", "lib/name"], "library name"),
        (
            &["build", "--link-object", "Cargo.toml"],
            "existing .o or .a",
        ),
    ] {
        let (out, err) = support::cli("module m\nfn main() -> u64 { 0 }", args, 2);
        assert!(err.contains(message), "{out}\n{err}");
    }
}
