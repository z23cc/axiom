//! Resolve an Axiom object against the target's embedded runtime. The runtime
//! already owns platform startup, TLS and imports. Its last RX segment is
//! reserved for the program, so no loader fixups or runtime code need moving.
mod elf;
mod macho;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

type Result<T> = std::result::Result<T, String>;
type Symbols<'a> = HashMap<&'a str, u64>;

fn bytes(data: &[u8], start: usize, len: usize) -> Result<&[u8]> {
    data.get(start..)
        .and_then(|s| s.get(..len))
        .ok_or_else(|| format!("truncated native image at {start:#x} (need {len} bytes)"))
}

fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(bytes(data, at, 2)?.try_into().unwrap()))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(data, at, 4)?.try_into().unwrap()))
}

fn u64_at(data: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(data, at, 8)?.try_into().unwrap()))
}

fn offset(data: &[u8], at: usize) -> Result<usize> {
    usize::try_from(u64_at(data, at)?).map_err(|_| "native image offset too large".into())
}

fn string(data: &[u8], index: u32) -> Result<&str> {
    let tail = data.get(index as usize..).ok_or("invalid string index")?;
    let end = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated symbol")?;
    std::str::from_utf8(&tail[..end]).map_err(|_| "non-UTF-8 symbol".into())
}

fn write32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn write64(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn resolve(symbols: &Symbols<'_>, name: &str) -> Result<u64> {
    symbols.get(name).copied().ok_or_else(|| {
        format!("undefined symbol `{name}` in bundled runtime (supply --link-object or --link-lib for external libraries)")
    })
}

pub fn link_native_object_with_runtime(obj: &[u8], out: &Path) -> Result<()> {
    link_native_object_with_runtime_opts(obj, out, true)
}

pub fn link_native_object_with_runtime_opts(obj: &[u8], out: &Path, metal: bool) -> Result<()> {
    link(obj, out, metal).map(|_| ())
}

pub(crate) fn link_with_inputs(
    obj: &[u8],
    out: &Path,
    inputs: &[std::ffi::OsString],
    metal: bool,
) -> Result<(usize, u64)> {
    if inputs.is_empty() {
        return link(obj, out, metal);
    }
    // Only the platform linker handles arbitrary archives and shared libraries.
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let object = dir.path().join("main.o");
    let executable = dir.path().join("app");
    fs::write(&object, obj).map_err(|e| format!("writing fast object: {e}"))?;
    let mut cmd = std::process::Command::new("cc");
    cmd.arg(object).args(inputs);
    crate::backend::codegen_llvm::link_archive(&mut cmd, metal, false)?;
    let result = cmd
        .arg("-o")
        .arg(&executable)
        .output()
        .map_err(|e| format!("invoking system linker via cc: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "system linker failed: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let image = fs::read(executable).map_err(|e| format!("reading linked image: {e}"))?;
    let base = match u32_at(obj, 0)? {
        0xfeed_facf => macho::main_address(&image)?,
        0x464c_457f => elf::main_address(&image)?,
        _ => return Err("unknown fast object format".into()),
    };
    publish(out, &image)?;
    Ok((image.len(), base))
}

/// Return the actual linked size and the unslid address of the program entry.
pub(crate) fn link(obj: &[u8], out: &Path, metal: bool) -> Result<(usize, u64)> {
    let (image, address) = match u32_at(obj, 0)? {
        0xfeed_facf => macho::link(obj, metal)?,
        0x464c_457f => elf::link(obj)?,
        _ => return Err("expected an Axiom ARM64 Mach-O or x86-64 ELF object".into()),
    };
    publish(out, &image)?;
    Ok((image.len(), address))
}

#[cfg(unix)]
fn matches_executable(out: &Path, image: &[u8]) -> std::io::Result<bool> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let meta = fs::symlink_metadata(out)?;
    if !meta.is_file()
        || meta.len() != image.len() as u64
        || meta.mode() & 0o7777 != 0o755
        || meta.uid() != crate::util::own_folder::own_user()
        || meta.nlink() != 1
    {
        return Ok(false);
    }
    let mut file = fs::File::open(out)?;
    let mut buf = [0; 8192];
    for chunk in image.chunks(buf.len()) {
        let bytes = &mut buf[..chunk.len()];
        file.read_exact(bytes)?;
        if bytes != chunk {
            return Ok(false);
        }
    }
    let current = fs::symlink_metadata(out)?;
    Ok(current.dev() == meta.dev()
        && current.ino() == meta.ino()
        && current.len() == meta.len()
        && current.mode() == meta.mode())
}

/// Publish a complete file on a fresh inode. Overwriting a previously executed
/// file in place can leave macOS with a stale signature for that inode.
pub(crate) fn publish(out: &Path, image: &[u8]) -> Result<()> {
    // Replacing identical bytes discards the OS's cached launch state.
    #[cfg(unix)]
    if matches_executable(out, image).unwrap_or(false) {
        return Ok(());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let save = || -> std::io::Result<()> {
        fs::create_dir_all(parent)?;
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".axiom-{}-{seq}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&temp)?;
        let result = (|| {
            file.write_all(image)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
            drop(file);
            fs::rename(&temp, out)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    };
    save().map_err(|err| format!("failed writing executable '{}': {err}", out.display()))
}
