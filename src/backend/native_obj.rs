//! Direct Relocatable Native Object Emitter (`Mach-O MH_OBJECT` ARM64 + `ELF64 ET_REL` x86_64).
//!
//! Bypasses LLVM IR emission and `-O3` compilation completely for `axiom build --fast` on
//! full-runtime programs (`Vec`, `Map`, `SoA`, `spawn`, `Time`, `Http`, `Json`), emitting a
//! standard relocatable `.o` directly from Axiom's native SSA machine code and linking it against
//! the content-hashed cached `libaxiom_rt.a` in ~15–25 ms.

use crate::backend::codegen_llvm::cached_runtime_archive_path;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static OBJ_SEQ: AtomicU64 = AtomicU64::new(0);

#[inline]
fn put_u16le(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u32le(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u64le(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn put_padded(buf: &mut Vec<u8>, s: &[u8], len: usize) {
    let take = s.len().min(len);
    buf.extend_from_slice(&s[..take]);
    for _ in take..len {
        buf.push(0);
    }
}

/// Emit a valid 64-bit Apple Silicon ARM64 relocatable Mach-O object (`.o`, `MH_OBJECT`).
///
/// - `words`: AArch64 instruction words starting with `entry_sym` (e.g. `"_main"`) at offset 0.
/// - `ext_calls`: `(word_idx, sym_name)` for each `BL #0` calling an external C symbol
///   (e.g. `"_axiom_vec_with_capacity"`).
pub fn emit_arm64_macho_object(
    words: &[u32],
    entry_sym: &str,
    ext_calls: &[(usize, String)],
) -> Vec<u8> {
    // Canonical Mach-O symbol table order:
    //   0: defined external entry symbol (`_main` in section 1, offset 0)
    //   1..: deduplicated undefined external symbols (`_axiom_*`)
    let mut sym_names: Vec<String> = Vec::new();
    let mut ext_idx: BTreeMap<String, u32> = BTreeMap::new();
    sym_names.push(entry_sym.to_string());
    for (_, name) in ext_calls {
        if !ext_idx.contains_key(name) {
            let idx = sym_names.len() as u32;
            ext_idx.insert(name.clone(), idx);
            sym_names.push(name.clone());
        }
    }

    // Build string table (leading NUL byte at index 0)
    let mut strtab: Vec<u8> = vec![0];
    let mut sym_strx: Vec<u32> = Vec::with_capacity(sym_names.len());
    for name in &sym_names {
        sym_strx.push(strtab.len() as u32);
        strtab.extend_from_slice(name.as_bytes());
        strtab.push(0);
    }
    while strtab.len() % 4 != 0 {
        strtab.push(0);
    }

    // Load commands:
    //   1. LC_SEGMENT_64 (72B header + 1 * 80B section_64 = 152B)
    //   2. LC_BUILD_VERSION (24B)
    //   3. LC_SYMTAB (24B)
    let hdr_size: u32 = 32;
    let seg_cmd_size: u32 = 72 + 80;
    let bv_cmd_size: u32 = 24;
    let sym_cmd_size: u32 = 24;
    let sizeofcmds: u32 = seg_cmd_size + bv_cmd_size + sym_cmd_size;

    let text_off: u32 = (hdr_size + sizeofcmds).div_ceil(16) * 16;
    let text_size: u32 = (words.len() * 4) as u32;
    let reloc_off: u32 = (text_off + text_size).div_ceil(8) * 8;
    let nreloc: u32 = ext_calls.len() as u32;
    let symoff: u32 = (reloc_off + nreloc * 8).div_ceil(8) * 8;
    let nsyms: u32 = sym_names.len() as u32;
    let stroff: u32 = symoff + nsyms * 16;
    let strsize: u32 = strtab.len() as u32;

    let mut out = Vec::with_capacity((stroff + strsize) as usize);

    // 1. mach_header_64 (32 bytes)
    put_u32le(&mut out, 0xfeed_facf); // MH_MAGIC_64
    put_u32le(&mut out, 0x0100_000c); // CPU_TYPE_ARM64
    put_u32le(&mut out, 0); // CPU_SUBTYPE_ARM64_ALL
    put_u32le(&mut out, 1); // MH_OBJECT
    put_u32le(&mut out, 3); // ncmds
    put_u32le(&mut out, sizeofcmds);
    put_u32le(&mut out, 0x0000_2000); // MH_SUBSECTIONS_VIA_SYMBOLS
    put_u32le(&mut out, 0); // reserved

    // 2. LC_SEGMENT_64 (152 bytes)
    put_u32le(&mut out, 0x19); // LC_SEGMENT_64
    put_u32le(&mut out, seg_cmd_size);
    put_padded(&mut out, b"", 16); // unnamed segment in MH_OBJECT
    put_u64le(&mut out, 0); // vmaddr
    put_u64le(&mut out, text_size as u64); // vmsize
    put_u64le(&mut out, text_off as u64); // fileoff
    put_u64le(&mut out, text_size as u64); // filesize
    put_u32le(&mut out, 7); // maxprot (rwx)
    put_u32le(&mut out, 5); // initprot (rx)
    put_u32le(&mut out, 1); // nsects
    put_u32le(&mut out, 0); // flags

    // section_64: __TEXT,__text (80 bytes)
    put_padded(&mut out, b"__text", 16);
    put_padded(&mut out, b"__TEXT", 16);
    put_u64le(&mut out, 0); // addr
    put_u64le(&mut out, text_size as u64); // size
    put_u32le(&mut out, text_off); // offset
    put_u32le(&mut out, 2); // align (2^2 = 4)
    put_u32le(&mut out, if nreloc > 0 { reloc_off } else { 0 });
    put_u32le(&mut out, nreloc);
    put_u32le(&mut out, 0x8000_0400); // S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS
    put_u32le(&mut out, 0); // reserved1
    put_u32le(&mut out, 0); // reserved2
    put_u32le(&mut out, 0); // reserved3

    // 3. LC_BUILD_VERSION (24 bytes, macOS 14.0)
    put_u32le(&mut out, 0x32); // LC_BUILD_VERSION
    put_u32le(&mut out, bv_cmd_size);
    put_u32le(&mut out, 1); // PLATFORM_MACOS
    put_u32le(&mut out, 0x000e_0000); // minos 14.0.0
    put_u32le(&mut out, 0x000e_0000); // sdk 14.0.0
    put_u32le(&mut out, 0); // ntools

    // 4. LC_SYMTAB (24 bytes)
    put_u32le(&mut out, 0x02); // LC_SYMTAB
    put_u32le(&mut out, sym_cmd_size);
    put_u32le(&mut out, symoff);
    put_u32le(&mut out, nsyms);
    put_u32le(&mut out, stroff);
    put_u32le(&mut out, strsize);

    // Pad to text_off and write AArch64 code
    while out.len() < text_off as usize {
        out.push(0);
    }
    for &w in words {
        put_u32le(&mut out, w);
    }

    // Pad to reloc_off and write ARM64_RELOC_BRANCH26 entries (8 bytes each)
    while out.len() < reloc_off as usize {
        out.push(0);
    }
    for (word_idx, name) in ext_calls {
        let sym_i = ext_idx[name];
        put_u32le(&mut out, (*word_idx as u32) * 4); // r_address
                                                     // r_symbolnum(24) | r_pcrel=1(bit24) | r_length=2(bits25..26) | r_extern=1(bit27) | r_type=2(ARM64_RELOC_BRANCH26)
        put_u32le(&mut out, (sym_i & 0x00ff_ffff) | 0x2d00_0000);
    }

    // Pad to symoff and write nlist_64 entries (16 bytes each)
    while out.len() < symoff as usize {
        out.push(0);
    }
    // Symbol 0: defined external entry (`_main`)
    put_u32le(&mut out, sym_strx[0]);
    out.push(0x0f); // N_EXT | N_SECT
    out.push(1); // section 1 (__TEXT,__text)
    put_u16le(&mut out, 0);
    put_u64le(&mut out, 0);
    // Symbols 1..: undefined externals (`_axiom_*`)
    for &strx in &sym_strx[1..] {
        put_u32le(&mut out, strx);
        out.push(0x01); // N_EXT | N_UNDF
        out.push(0); // NO_SECT
        put_u16le(&mut out, 0);
        put_u64le(&mut out, 0);
    }

    // String table
    out.extend_from_slice(&strtab);
    out
}

/// Emit a valid 64-bit Linux x86_64 relocatable ELF64 object (`.o`, `ET_REL`).
///
/// - `code`: System V AMD64 machine bytes starting with `entry_sym` (e.g. `"main"`) at offset 0.
/// - `ext_calls`: `(rel32_byte_off, sym_name)` for each `E8 00 00 00 00` (`CALL rel32`) calling an
///   external C symbol (`R_X86_64_PLT32`, addend `-4`).
pub fn emit_x86_64_elf_object(
    code: &[u8],
    entry_sym: &str,
    ext_calls: &[(usize, String)],
) -> Vec<u8> {
    // Sections:
    //   0: SHT_NULL
    //   1: .text
    //   2: .rela.text
    //   3: .symtab
    //   4: .strtab
    //   5: .shstrtab
    let shstrtab: &[u8] = b"\0.text\0.rela.text\0.symtab\0.strtab\0.shstrtab\0";
    let sh_text_name = 1u32;
    let sh_rela_name = 7u32;
    let sh_sym_name = 18u32;
    let sh_str_name = 26u32;
    let sh_shstr_name = 34u32;

    // Symbol table:
    //   0: STN_UNDEF
    //   1: STB_GLOBAL entry_sym (shndx = 1, value = 0)
    //   2..: STB_GLOBAL external undefined symbols
    let mut strtab: Vec<u8> = vec![0];
    let mut sym_strx: Vec<u32> = Vec::new();
    let mut ext_idx: BTreeMap<String, u32> = BTreeMap::new();

    // Entry symbol (index 1)
    sym_strx.push(strtab.len() as u32);
    strtab.extend_from_slice(entry_sym.as_bytes());
    strtab.push(0);

    for (_, name) in ext_calls {
        if !ext_idx.contains_key(name) {
            let idx = (sym_strx.len() + 1) as u32; // +1 for STN_UNDEF
            ext_idx.insert(name.clone(), idx);
            sym_strx.push(strtab.len() as u32);
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
        }
    }

    let mut rela_bytes: Vec<u8> = Vec::with_capacity(ext_calls.len() * 24);
    for (rel_off, name) in ext_calls {
        let sym_i = ext_idx[name] as u64;
        put_u64le(&mut rela_bytes, *rel_off as u64); // r_offset
        put_u64le(&mut rela_bytes, (sym_i << 32) | 4); // R_X86_64_PLT32 = 4
        put_u64le(&mut rela_bytes, (-4i64) as u64); // r_addend = -4
    }

    let mut symtab_bytes: Vec<u8> = Vec::with_capacity((sym_strx.len() + 1) * 24);
    // Symbol 0: STN_UNDEF
    symtab_bytes.extend_from_slice(&[0u8; 24]);
    // Symbol 1: defined global entry
    put_u32le(&mut symtab_bytes, sym_strx[0]);
    symtab_bytes.push((1 << 4) | 2); // STB_GLOBAL | STT_FUNC
    symtab_bytes.push(0);
    put_u16le(&mut symtab_bytes, 1); // .text
    put_u64le(&mut symtab_bytes, 0);
    put_u64le(&mut symtab_bytes, code.len() as u64);
    // Symbols 2..: undefined externals
    for &strx in &sym_strx[1..] {
        put_u32le(&mut symtab_bytes, strx);
        symtab_bytes.push(1 << 4); // STB_GLOBAL | STT_NOTYPE
        symtab_bytes.push(0);
        put_u16le(&mut symtab_bytes, 0); // SHN_UNDEF
        put_u64le(&mut symtab_bytes, 0);
        put_u64le(&mut symtab_bytes, 0);
    }

    let ehdr_size = 64usize;
    let text_off = ehdr_size;
    let rela_off = (text_off + code.len()).div_ceil(8) * 8;
    let sym_off = (rela_off + rela_bytes.len()).div_ceil(8) * 8;
    let str_off = sym_off + symtab_bytes.len();
    let shstr_off = str_off + strtab.len();
    let shoff = (shstr_off + shstrtab.len()).div_ceil(8) * 8;

    let mut out = Vec::with_capacity(shoff + 6 * 64);

    // ELF64 header (64 bytes)
    out.extend_from_slice(&[
        0x7f, b'E', b'L', b'F', // magic
        2, 1, 1, 0, // 64-bit, LE, v1, SysV
        0, 0, 0, 0, 0, 0, 0, 0,
    ]);
    put_u16le(&mut out, 1); // ET_REL
    put_u16le(&mut out, 62); // EM_X86_64
    put_u32le(&mut out, 1); // EV_CURRENT
    put_u64le(&mut out, 0); // e_entry
    put_u64le(&mut out, 0); // e_phoff
    put_u64le(&mut out, shoff as u64); // e_shoff
    put_u32le(&mut out, 0); // e_flags
    put_u16le(&mut out, 64); // e_ehsize
    put_u16le(&mut out, 0); // e_phentsize
    put_u16le(&mut out, 0); // e_phnum
    put_u16le(&mut out, 64); // e_shentsize
    put_u16le(&mut out, 6); // e_shnum
    put_u16le(&mut out, 5); // e_shstrndx (.shstrtab)

    out.extend_from_slice(code);
    while out.len() < rela_off {
        out.push(0);
    }
    out.extend_from_slice(&rela_bytes);
    while out.len() < sym_off {
        out.push(0);
    }
    out.extend_from_slice(&symtab_bytes);
    out.extend_from_slice(&strtab);
    out.extend_from_slice(shstrtab);
    while out.len() < shoff {
        out.push(0);
    }

    let push_shdr = |buf: &mut Vec<u8>,
                     name: u32,
                     ty: u32,
                     flags: u64,
                     off: usize,
                     sz: usize,
                     link: u32,
                     info: u32,
                     align: u64,
                     entsize: u64| {
        put_u32le(buf, name);
        put_u32le(buf, ty);
        put_u64le(buf, flags);
        put_u64le(buf, 0); // sh_addr
        put_u64le(buf, off as u64);
        put_u64le(buf, sz as u64);
        put_u32le(buf, link);
        put_u32le(buf, info);
        put_u64le(buf, align);
        put_u64le(buf, entsize);
    };

    // 0: SHT_NULL
    push_shdr(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    // 1: .text (SHT_PROGBITS=1, SHF_ALLOC|SHF_EXECINSTR=6)
    push_shdr(
        &mut out,
        sh_text_name,
        1,
        6,
        text_off,
        code.len(),
        0,
        0,
        16,
        0,
    );
    // 2: .rela.text (SHT_RELA=4, link=.symtab(3), info=.text(1))
    push_shdr(
        &mut out,
        sh_rela_name,
        4,
        0,
        rela_off,
        rela_bytes.len(),
        3,
        1,
        8,
        24,
    );
    // 3: .symtab (SHT_SYMTAB=2, link=.strtab(4), info=1 (first global))
    push_shdr(
        &mut out,
        sh_sym_name,
        2,
        0,
        sym_off,
        symtab_bytes.len(),
        4,
        1,
        8,
        24,
    );
    // 4: .strtab (SHT_STRTAB=3)
    push_shdr(
        &mut out,
        sh_str_name,
        3,
        0,
        str_off,
        strtab.len(),
        0,
        0,
        1,
        0,
    );
    // 5: .shstrtab (SHT_STRTAB=3)
    push_shdr(
        &mut out,
        sh_shstr_name,
        3,
        0,
        shstr_off,
        shstrtab.len(),
        0,
        0,
        1,
        0,
    );

    out
}

#[cfg(target_os = "macos")]
fn cached_macos_ld_env() -> Option<(String, String)> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Option<(String, String)>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let cache_file = std::env::temp_dir().join("axiom_macos_ld_env_v1.txt");
            if let Ok(text) = fs::read_to_string(&cache_file) {
                let mut lines = text.lines();
                if let (Some(sdk), Some(ver)) = (lines.next(), lines.next()) {
                    if !sdk.is_empty() && !ver.is_empty() && Path::new(sdk).exists() {
                        return Some((sdk.to_string(), ver.to_string()));
                    }
                }
            }
            let sdk_out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
            if !sdk_out.status.success() {
                return None;
            }
            let sdk = String::from_utf8_lossy(&sdk_out.stdout).trim().to_string();
            let ver_out = Command::new("sw_vers")
                .arg("-productVersion")
                .output()
                .ok()?;
            let raw_ver = if ver_out.status.success() {
                String::from_utf8_lossy(&ver_out.stdout).trim().to_string()
            } else {
                "15.0".to_string()
            };
            let ver = {
                let mut parts = raw_ver.split('.');
                match (parts.next(), parts.next()) {
                    (Some(maj), Some(min)) => format!("{maj}.{min}"),
                    (Some(maj), None) => format!("{maj}.0"),
                    _ => "15.0".to_string(),
                }
            };
            if sdk.is_empty() || !Path::new(&sdk).exists() {
                return None;
            }
            let _ = fs::write(&cache_file, format!("{sdk}\n{ver}\n"));
            Some((sdk, ver))
        })
        .clone()
}

/// Link a relocatable native `.o` directly with the cached `libaxiom_rt.a` (ZERO LLVM passes!).
pub fn link_native_object_with_runtime(obj_bytes: &[u8], out_bin: &Path) -> Result<(), String> {
    link_native_object_with_runtime_opts(obj_bytes, out_bin, true)
}

/// Link a relocatable native `.o` directly with the cached `libaxiom_rt.a` (ZERO LLVM passes!).
/// On macOS ARM64, invokes `/usr/bin/ld` directly (bypassing the `clang` driver and skipping
/// unused Metal/Foundation frameworks when `!needs_metal`) and maintains a content-addressed
/// linked-binary cache so repeat `--fast` builds of unchanged machine code finish in < 1 ms.
pub fn link_native_object_with_runtime_opts(
    obj_bytes: &[u8],
    out_bin: &Path,
    needs_metal: bool,
) -> Result<(), String> {
    if let Some(parent) = out_bin.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
    }
    let archive = cached_runtime_archive_path()?;

    // Content-addressed linked-binary cache: SHA-256(obj_bytes + runtime archive identity + flags)
    let link_cache_path = {
        let mut h_in = Vec::with_capacity(obj_bytes.len() + 128);
        h_in.extend_from_slice(b"ax_fast_link_v1\0");
        h_in.extend_from_slice(archive.to_string_lossy().as_bytes());
        if let Ok(meta) = fs::metadata(&archive) {
            h_in.extend_from_slice(&meta.len().to_le_bytes());
            if let Ok(mtime) = meta.modified() {
                if let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH) {
                    h_in.extend_from_slice(&dur.as_nanos().to_le_bytes());
                }
            }
        }
        h_in.push(u8::from(needs_metal));
        h_in.extend_from_slice(obj_bytes);
        let digest = crate::sha256::sha256_bytes(&h_in);
        let mut hex = String::with_capacity(32);
        for b in &digest[..16] {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        let dir = std::env::temp_dir().join("axiom_fast_link_cache_v1");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{hex}.bin"))
    };
    if link_cache_path.exists() && fs::copy(&link_cache_path, out_bin).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(out_bin, fs::Permissions::from_mode(0o755));
        }
        return Ok(());
    }

    let seq = OBJ_SEQ.fetch_add(1, Ordering::Relaxed);
    let obj_path = std::env::temp_dir().join(format!("axiom_fast_{}_{seq}.o", std::process::id()));
    fs::write(&obj_path, obj_bytes).map_err(|e| format!("failed writing native object: {e}"))?;

    let cache_linked_bin = |bin: &Path| {
        let tmp = link_cache_path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        if fs::copy(bin, &tmp).is_ok() {
            let _ = fs::rename(&tmp, &link_cache_path);
            let _ = fs::remove_file(&tmp);
        }
    };

    // Fast path on macOS ARM64: invoke `/usr/bin/ld` directly (skips clang driver ~55 ms + unused frameworks ~40 ms!)
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if Path::new("/usr/bin/ld").exists() {
        if let Some((sdk, ver)) = cached_macos_ld_env() {
            let mut ld = Command::new("/usr/bin/ld");
            ld.args([
                "-arch",
                "arm64",
                "-platform_version",
                "macos",
                &ver,
                &ver,
                "-syslibroot",
                &sdk,
            ])
            .arg(&obj_path)
            .arg(&archive)
            .arg("-lSystem");
            if needs_metal {
                ld.args(["-framework", "Metal", "-framework", "Foundation"]);
            }
            ld.arg("-o").arg(out_bin);
            if let Ok(out) = ld.output() {
                if out.status.success() {
                    let _ = fs::remove_file(&obj_path);
                    cache_linked_bin(out_bin);
                    return Ok(());
                }
            }
        }
    }

    let clang_bin = if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
        "/opt/homebrew/opt/llvm/bin/clang"
    } else if cfg!(target_os = "linux") && Path::new("/usr/bin/cc").exists() {
        "/usr/bin/cc"
    } else {
        "clang"
    };
    let mut cmd = Command::new(clang_bin);
    #[cfg(target_os = "linux")]
    if Path::new("/usr/bin/ld.lld").exists() || Path::new("/usr/local/bin/ld.lld").exists() {
        cmd.arg("-fuse-ld=lld");
    }
    cmd.arg(&obj_path).arg(&archive);
    if cfg!(target_os = "macos") {
        if needs_metal {
            cmd.args(["-framework", "Metal", "-framework", "Foundation"]);
        }
    } else {
        cmd.args(["-lm", "-lpthread"]);
    }
    cmd.arg("-o").arg(out_bin);

    let output = cmd.output();
    let _ = fs::remove_file(&obj_path);
    let output = output.map_err(|e| format!("failed invoking linker ({clang_bin}): {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("native object link failed:\n{stderr}"));
    }
    cache_linked_bin(out_bin);
    Ok(())
}
