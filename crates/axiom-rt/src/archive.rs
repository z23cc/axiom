//! Embedded C runtime archives (`libaxiom_rt.a`) and fast-linker platform runtime blobs.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

pub const LIBAXIOM_RT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libaxiom_rt.a"));
pub const LIBAXIOM_RT_DWARF: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/dwarf/libaxiom_rt.a"));

pub const FAST_MACOS_BASIC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos-basic"));
pub const FAST_MACOS_SMALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos-small"));
pub const FAST_MACOS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-macos"));
pub const FAST_METAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-metal"));

pub const FAST_LINUX_BASIC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux-basic"));
pub const FAST_LINUX_SMALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux-small"));
pub const FAST_LINUX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fast-linux"));

/// Return a persistent content-addressed on-disk path to the embedded `libaxiom_rt.a` archive,
/// avoiding redundant archive writes on every native/fast build.
pub fn cached_runtime_archive_path() -> Result<PathBuf, String> {
    runtime_archive(false)
}

pub fn runtime_archive(debug: bool) -> Result<PathBuf, String> {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static DEBUG_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let (runtime, cache): (&[u8], _) = if debug {
        (LIBAXIOM_RT_DWARF, &DEBUG_NAME)
    } else {
        (LIBAXIOM_RT, &NAME)
    };
    let name = cache.get_or_init(|| {
        let hash = crate::util::sha256::sha256_hex(runtime);
        format!("axiom_rt_cache_{}.a", &hash[..16])
    });
    let folder = crate::util::own_folder::own_folder()?;
    let target = folder.join(name);
    if !target.exists() {
        static WRITE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = WRITE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = folder.join(format!("axiom_rt_tmp_{}_{id}.a", std::process::id()));
        fs::write(&tmp, runtime).map_err(|e| format!("writing runtime archive failed: {e}"))?;
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&tmp);
            if !target.exists() {
                fs::write(&target, runtime)
                    .map_err(|e| format!("writing runtime archive failed: {e}"))?;
            }
        }
    }
    Ok(target)
}

pub fn link_archive(cmd: &mut Command, metal: bool, debug: bool) -> Result<(), String> {
    cmd.arg(runtime_archive(debug)?);
    if cfg!(target_os = "macos") {
        if metal {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        }
    } else {
        cmd.args(["-lm", "-lpthread"]);
    }
    Ok(())
}
