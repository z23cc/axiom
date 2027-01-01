//! Low-level runtime support, C runtime archive embedding, process worker isolation,
//! and zero-dependency utilities (`json`, `sha256`, `http`, `rpc`, `own_folder`).

use std::sync::OnceLock;

pub mod archive;
pub mod jit_rt;
pub mod util;
pub mod worker;

pub use util::{http, json, own_folder, rpc, sha256};

static CACHE_BUILD_ID: OnceLock<String> = OnceLock::new();

/// Register the compiler source build ID (called once by the `axiom` CLI binary at startup).
pub fn set_cache_build_id(id: &str) {
    let _ = CACHE_BUILD_ID.set(id.to_owned());
}

/// Stable per-build digest used to version disk proof/codegen caches without forcing lower
/// workspace crates to depend on `axiom-build-id` at compile time.
pub fn cache_build_id() -> &'static str {
    CACHE_BUILD_ID
        .get_or_init(|| {
            let exe = std::env::current_exe()
                .ok()
                .and_then(|p| std::fs::read(p).ok());
            match exe {
                Some(bytes) => {
                    let digest = util::sha256::sha256_bytes(&bytes);
                    let mut hex = String::with_capacity(16);
                    for b in &digest[..8] {
                        use std::fmt::Write as _;
                        let _ = write!(&mut hex, "{b:02x}");
                    }
                    hex
                }
                None => env!("CARGO_PKG_VERSION").to_owned(),
            }
        })
        .as_str()
}
