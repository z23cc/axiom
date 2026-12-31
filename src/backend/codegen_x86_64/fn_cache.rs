//! Machine code of single x86_64 functions, kept in one append-only log.
//!
//! Mirrors `codegen_arm64/fn_cache.rs`: the log lives in memory and in a temp file with the
//! same bytes (`body length | key | code | checksum`), rejecting torn writes via FNV-1a checksum.

use crate::frontend::fn_key::Digest;
use crate::util::own_folder::own_folder;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

/// A full log starts over. 16 MB holds roughly 80,000 small functions.
const MAX_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CachedX86FnCode {
    pub bytes: Vec<u8>,
    pub call_patches: Vec<(usize, String)>,
    pub str_patches: Vec<(usize, Vec<u8>)>,
    pub jit_str_patches: Vec<(usize, Vec<u8>)>,
    pub jit_rt_patches: Vec<(usize, String)>,
    pub needs_print_u64: bool,
    pub needs_print_i64: bool,
    pub simd_loops: u32,
    pub regalloc_reused: u32,
    pub spills_avoided: u32,
    pub ssa_direct: bool,
    pub ssa_loops_unrolled: u32,
    pub ssa_spills_used: u32,
    pub ssa_f64_ops: u32,
}

/// Which compiles may reuse a function's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Shared,
    Jit,
    Fast,
}

impl Mode {
    pub(super) fn of(jit: bool) -> Self {
        if jit {
            Mode::Jit
        } else {
            Mode::Fast
        }
    }
}

/// The file name carries the compiler build, so new codegen never meets old code. The code in the
/// file runs, so without a private place there is no file.
pub fn fn_cache_disk_path() -> Option<PathBuf> {
    let name = concat!("axiom_x64_fn_cache_", env!("AXIOM_BUILD_ID"), ".bin");
    Some(own_folder().ok()?.join(name))
}

pub(super) fn lookup(digest: &Digest, jit: bool) -> Option<CachedX86FnCode> {
    let log = log().read().ok()?;
    log.get(digest, Mode::of(jit))
        .or_else(|| log.get(digest, Mode::Shared))
}

pub(super) fn store(entries: &[(Digest, Mode, CachedX86FnCode)]) {
    if entries.is_empty() {
        return;
    }
    let mut records = Vec::new();
    for (digest, mode, code) in entries {
        encode_record(&mut records, digest, *mode, code);
    }
    if let Ok(mut log) = log().write() {
        if log.bytes.len() + records.len() > MAX_BYTES {
            *log = Log::default();
        }
        log.append(&records);
    }
    let _ = append_to_disk(&records);
}

fn append_to_disk(records: &[u8]) -> std::io::Result<()> {
    let Some(path) = fn_cache_disk_path() else {
        return Ok(());
    };
    let used = fs::metadata(&path).map_or(0, |m| m.len() as usize);
    if used + records.len() > MAX_BYTES {
        let fresh = path.with_extension(std::process::id().to_string());
        fs::write(&fresh, records)?;
        return fs::rename(&fresh, &path);
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(records)
}

fn log() -> &'static RwLock<Log> {
    static LOG: OnceLock<RwLock<Log>> = OnceLock::new();
    LOG.get_or_init(|| {
        let saved = fn_cache_disk_path().and_then(|path| fs::read(path).ok());
        let mut log = Log {
            bytes: saved.unwrap_or_default(),
            index: HashMap::new(),
        };
        log.index_from(0);
        RwLock::new(log)
    })
}

const KEY_LEN: usize = 33;
const SUM_LEN: usize = 8;

#[derive(Default)]
struct Log {
    bytes: Vec<u8>,
    index: HashMap<[u8; KEY_LEN], Range<usize>>,
}

impl Log {
    fn append(&mut self, records: &[u8]) {
        let start = self.bytes.len();
        self.bytes.extend_from_slice(records);
        self.index_from(start);
    }

    fn index_from(&mut self, mut at: usize) {
        while let Some(len) = self.bytes.get(at..at + 4) {
            let start = at + 4;
            let end = start + u32::from_le_bytes(len.try_into().expect("four bytes")) as usize;
            if end > self.bytes.len() || end - start < KEY_LEN + SUM_LEN {
                break;
            }
            let code = start + KEY_LEN;
            let key = self.bytes[start..code].try_into().expect("key length");
            self.index.insert(key, code..end);
            at = end;
        }
    }

    fn get(&self, digest: &Digest, mode: Mode) -> Option<CachedX86FnCode> {
        let key = record_key(digest, mode);
        let body = &self.bytes[self.index.get(&key)?.clone()];
        let (code, sum) = body.split_at(body.len() - SUM_LEN);
        if checksum(&key, code).to_le_bytes() != sum {
            return None;
        }
        decode(code)
    }
}

fn record_key(digest: &Digest, mode: Mode) -> [u8; KEY_LEN] {
    let mut key = [mode as u8; KEY_LEN];
    key[..digest.len()].copy_from_slice(digest);
    key
}

fn checksum(key: &[u8], code: &[u8]) -> u64 {
    key.iter()
        .chain(code)
        .fold(0xcbf2_9ce4_8422_2325, |h: u64, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

fn encode_record(out: &mut Vec<u8>, digest: &Digest, mode: Mode, code: &CachedX86FnCode) {
    let key = record_key(digest, mode);
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&key);
    let code_at = out.len();
    encode(out, code);
    let sum = checksum(&key, &out[code_at..]);
    out.extend_from_slice(&sum.to_le_bytes());
    let len = (out.len() - start - 4) as u32;
    out[start..start + 4].copy_from_slice(&len.to_le_bytes());
}

fn encode(out: &mut Vec<u8>, c: &CachedX86FnCode) {
    let mut u32s = |vs: &[u32]| {
        vs.iter()
            .for_each(|v| out.extend_from_slice(&v.to_le_bytes()))
    };
    let flags = u32::from(c.needs_print_u64)
        | (u32::from(c.needs_print_i64) << 1)
        | (u32::from(c.ssa_direct) << 2);
    u32s(&[
        flags,
        c.simd_loops,
        c.regalloc_reused,
        c.spills_avoided,
        c.ssa_loops_unrolled,
        c.ssa_spills_used,
        c.ssa_f64_ops,
        c.bytes.len() as u32,
        c.call_patches.len() as u32,
        c.str_patches.len() as u32,
        c.jit_str_patches.len() as u32,
        c.jit_rt_patches.len() as u32,
    ]);
    out.extend_from_slice(&c.bytes);
    let calls = c.call_patches.iter().map(|(at, s)| (*at, s.as_bytes()));
    let strings = c.str_patches.iter().map(|(at, s)| (*at, s.as_slice()));
    let jit_strs = c.jit_str_patches.iter().map(|(at, s)| (*at, s.as_slice()));
    let jit_rts = c.jit_rt_patches.iter().map(|(at, s)| (*at, s.as_bytes()));
    for (at, bytes) in calls.chain(strings).chain(jit_strs).chain(jit_rts) {
        out.extend_from_slice(&(at as u32).to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
}

fn decode(code: &[u8]) -> Option<CachedX86FnCode> {
    let mut r = Reader(code);
    let [flags, simd_loops, regalloc_reused, spills_avoided, ssa_loops_unrolled, ssa_spills_used, ssa_f64_ops] =
        r.array()?;
    let [nbytes, calls, strings, jit_strs, jit_rts]: [u32; 5] = r.array()?;
    let bytes = r.take(nbytes as usize)?.to_vec();
    let call_patches = (0..calls)
        .map(|_| {
            let (at, name) = r.patch()?;
            Some((at, String::from_utf8(name).ok()?))
        })
        .collect::<Option<_>>()?;
    let str_patches = (0..strings).map(|_| r.patch()).collect::<Option<_>>()?;
    let jit_str_patches = (0..jit_strs).map(|_| r.patch()).collect::<Option<_>>()?;
    let jit_rt_patches = (0..jit_rts)
        .map(|_| {
            let (at, name) = r.patch()?;
            Some((at, String::from_utf8(name).ok()?))
        })
        .collect::<Option<_>>()?;
    let c = CachedX86FnCode {
        bytes,
        call_patches,
        str_patches,
        jit_str_patches,
        jit_rt_patches,
        needs_print_u64: flags & 1 != 0,
        needs_print_i64: flags & 2 != 0,
        ssa_direct: flags & 4 != 0,
        simd_loops,
        regalloc_reused,
        spills_avoided,
        ssa_loops_unrolled,
        ssa_spills_used,
        ssa_f64_ops,
    };
    r.0.is_empty().then_some(c)
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let (head, tail) = self.0.split_at_checked(len)?;
        self.0 = tail;
        Some(head)
    }

    fn u32s(&mut self, count: u32) -> Option<Vec<u32>> {
        let bytes = self.take((count as usize).checked_mul(4)?)?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect(),
        )
    }

    fn array<const N: usize>(&mut self) -> Option<[u32; N]> {
        self.u32s(N as u32)?.try_into().ok()
    }

    fn patch(&mut self) -> Option<(usize, Vec<u8>)> {
        let [at, len] = self.array()?;
        Some((at as usize, self.take(len as usize)?.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(byte: u8) -> CachedX86FnCode {
        CachedX86FnCode {
            bytes: vec![0x55, byte, 0xc3],
            call_patches: vec![(1, "helper".into())],
            str_patches: vec![(2, b"hi\0".to_vec())],
            jit_str_patches: vec![(0, b"cached".to_vec())],
            jit_rt_patches: vec![(2, "axiom_str_len".into())],
            needs_print_u64: true,
            needs_print_i64: false,
            simd_loops: 1,
            regalloc_reused: 4,
            spills_avoided: 2,
            ssa_direct: true,
            ssa_loops_unrolled: 1,
            ssa_spills_used: 0,
            ssa_f64_ops: 3,
        }
    }

    #[test]
    fn x86_fn_cache_roundtrip_and_torn_record_rejection() {
        let mut records = Vec::new();
        encode_record(&mut records, &[7; 32], Mode::Jit, &sample(0x90));
        let first = records.len();
        encode_record(&mut records, &[8; 32], Mode::Shared, &sample(0xcc));

        let mut log = Log::default();
        log.append(&records);
        assert_eq!(log.get(&[7; 32], Mode::Jit), Some(sample(0x90)));
        assert_eq!(log.get(&[8; 32], Mode::Shared), Some(sample(0xcc)));

        // Truncate second record: first still hits, torn second misses cleanly.
        let mut torn = Log::default();
        torn.append(&records[..first + 10]);
        assert_eq!(torn.get(&[7; 32], Mode::Jit), Some(sample(0x90)));
        assert_eq!(torn.get(&[8; 32], Mode::Shared), None);
    }
}
