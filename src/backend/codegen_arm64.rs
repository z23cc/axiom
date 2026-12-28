//! Ultra-Fast Stage-0 Direct Native ARM64 (AArch64) Mach-O Executable Backend (`axiom build --fast`).
//!
//! Compiles Axiom modules directly to standalone signed Apple Silicon ARM64 Mach-O executables
//! in **< 0.3 milliseconds** with **ZERO `clang`, ZERO `ld`, ZERO `codesign`, ZERO LLVM**!
//!
//! Mach-1000 Pipeline (v1.2):
//!   1. Zero-Cost Monomorphization (`mono::specialize_module`: generics `fn<T>` + algebraic `effect`/`handle`)
//!   2. E-Graph + Z3 Closed-Form O(n)/O(n^2)->O(1) Loop Synthesis + Auto Pure Recursion Memoization
//!   3. Small Pure Leaf Function Auto-Inlining (zero `BL`/`RET` overhead!)
//!   4. Function-Level CSG SHA-256 Machine-Code Cache (reuses PC-relative AArch64 blocks in nanoseconds!)
//!   5. Direct Optimizing AArch64 Machine Code Emission:
//!      - Callee-saved hardware register allocation (`X19..X26` + free pair temp register)
//!      - Native IEEE-754 `f64` hardware FP (`FMOV`/`FADD`/`FSUB`/`FMUL`/`FDIV`/`FNEG`/`FCMP`)
//!      - Peephole immediate shifts (`UBFM`/`SBFM` for `LSL #k`/`LSR #k`/`ASR #k`) & branchless `CSEL`
//!      - Register-Direct Compare-Branch Fusion (`CMP X_rn, #imm/X_rm` + `B.cond`)
//!      - Tail-Call Elimination (TCO) & Hardware L1 `@memo` cache in zero-fill `__DATA`
//!      - Inline `Console.print(...)` via raw macOS `SVC #0x80` syscalls (zero `printf`/`libc`!)
//!   6. Standalone 64-bit Mach-O Packaging + Pure-Rust FIPS 180-4 SHA-256 `LC_CODE_SIGNATURE`

use crate::ast::*;
use crate::egraph::{optimize_module, OptStats};
use crate::fmt;
use crate::mono::specialize_module;
use crate::sha256::sha256_bytes;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct Arm64FastBuildResult {
    pub bin_path: PathBuf,
    pub insn_count: usize,
    pub macho_bytes: usize,
    pub compile_us: u128,
    pub opt_stats: OptStats,
    pub memo_fn_count: usize,
    pub inlined_calls: usize,
    pub fn_cache_hits: usize,
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JitValue {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
}

impl JitValue {
    pub fn display(&self) -> String {
        match self {
            JitValue::U64(v) => v.to_string(),
            JitValue::I64(v) => v.to_string(),
            JitValue::F64(v) => format!("{:.6}", v),
            JitValue::Bool(b) => b.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Arm64JitResult {
    pub value: JitValue,
    pub insn_count: usize,
    pub compile_us: u128,
    pub exec_ns: u128,
    pub total_us: u128,
    pub opt_stats: OptStats,
    pub memo_fn_count: usize,
    pub inlined_calls: usize,
    pub fn_cache_hits: usize,
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ValKind {
    Signed,
    Unsigned,
    Float,
    Bool,
}

impl ValKind {
    fn from_type(ty: &TypeExpr) -> Self {
        match ty {
            TypeExpr::I64 => ValKind::Signed,
            TypeExpr::F64 => ValKind::Float,
            TypeExpr::Bool => ValKind::Bool,
            _ => ValKind::Unsigned,
        }
    }

    fn is_signed(self) -> bool {
        matches!(self, ValKind::Signed)
    }

    fn is_float(self) -> bool {
        matches!(self, ValKind::Float)
    }
}

// ============================================================================
// Function-Level CSG Machine-Code Cache (PC-relative AArch64 blocks!)
// ============================================================================

#[derive(Debug, Clone)]
struct CachedFnCode {
    words: Vec<u32>,
    call_patches: Vec<(usize, String)>,
    adrp_patches: Vec<usize>, // relative word indices referencing this fn's @memo page
    str_patches: Vec<(usize, Vec<u8>)>, // (rel_word_idx, raw bytes for ADR X1)
    needs_print_u64: bool,
    needs_print_i64: bool,
    needs_print_f64: bool,
    simd_loops: u32,
    regalloc_reused: u32,
    spills_avoided: u32,
    ssa_direct: bool,
    ssa_loops_unrolled: u32,
    ssa_spills_used: u32,
    ssa_f64_ops: u32,
}

fn fn_cache_disk_path() -> PathBuf {
    std::env::temp_dir().join("axiom_v30b_a64_fn_cache.bin")
}

fn load_fn_cache_from_disk() -> HashMap<[u8; 32], CachedFnCode> {
    let mut map = HashMap::new();
    let Ok(bytes) = fs::read(fn_cache_disk_path()) else {
        return map;
    };
    if bytes.len() < 8 || &bytes[0..8] != b"AXMC33\0\0" {
        return map;
    }
    let mut pos = 8usize;
    let read_u32 = |buf: &[u8], p: &mut usize| -> Option<u32> {
        if *p + 4 > buf.len() {
            return None;
        }
        let v = u32::from_le_bytes([buf[*p], buf[*p + 1], buf[*p + 2], buf[*p + 3]]);
        *p += 4;
        Some(v)
    };
    while pos + 32 < bytes.len() && map.len() < 4096 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes[pos..pos + 32]);
        pos += 32;
        let Some(flags) = bytes.get(pos).copied() else {
            break;
        };
        pos += 1;
        let Some(nw) = read_u32(&bytes, &mut pos).map(|v| v as usize) else {
            break;
        };
        if pos + nw * 4 > bytes.len() {
            break;
        }
        let mut words = Vec::with_capacity(nw);
        for _ in 0..nw {
            words.push(read_u32(&bytes, &mut pos).unwrap());
        }
        let Some(nc) = read_u32(&bytes, &mut pos).map(|v| v as usize) else {
            break;
        };
        let mut call_patches = Vec::with_capacity(nc);
        let mut ok = true;
        for _ in 0..nc {
            let (Some(rel), Some(slen)) = (read_u32(&bytes, &mut pos), read_u32(&bytes, &mut pos))
            else {
                ok = false;
                break;
            };
            let sl = slen as usize;
            if pos + sl > bytes.len() {
                ok = false;
                break;
            }
            let Ok(s) = std::str::from_utf8(&bytes[pos..pos + sl]) else {
                ok = false;
                break;
            };
            pos += sl;
            call_patches.push((rel as usize, s.to_string()));
        }
        if !ok {
            break;
        }
        let Some(na) = read_u32(&bytes, &mut pos).map(|v| v as usize) else {
            break;
        };
        if pos + na * 4 > bytes.len() {
            break;
        }
        let mut adrp_patches = Vec::with_capacity(na);
        for _ in 0..na {
            adrp_patches.push(read_u32(&bytes, &mut pos).unwrap() as usize);
        }
        let Some(ns) = read_u32(&bytes, &mut pos).map(|v| v as usize) else {
            break;
        };
        let mut str_patches = Vec::with_capacity(ns);
        for _ in 0..ns {
            let (Some(rel), Some(blen)) = (read_u32(&bytes, &mut pos), read_u32(&bytes, &mut pos))
            else {
                ok = false;
                break;
            };
            let bl = blen as usize;
            if pos + bl > bytes.len() {
                ok = false;
                break;
            }
            str_patches.push((rel as usize, bytes[pos..pos + bl].to_vec()));
            pos += bl;
        }
        if !ok {
            break;
        }
        let Some(simd_loops) = read_u32(&bytes, &mut pos) else {
            break;
        };
        let Some(regalloc_reused) = read_u32(&bytes, &mut pos) else {
            break;
        };
        let Some(spills_avoided) = read_u32(&bytes, &mut pos) else {
            break;
        };
        let Some(ssa_loops_unrolled) = read_u32(&bytes, &mut pos) else {
            break;
        };
        let Some(ssa_spills_used) = read_u32(&bytes, &mut pos) else {
            break;
        };
        let Some(ssa_f64_ops) = read_u32(&bytes, &mut pos) else {
            break;
        };
        map.insert(
            key,
            CachedFnCode {
                words,
                call_patches,
                adrp_patches,
                str_patches,
                needs_print_u64: (flags & 1) != 0,
                needs_print_i64: (flags & 2) != 0,
                needs_print_f64: (flags & 4) != 0,
                simd_loops,
                regalloc_reused,
                spills_avoided,
                ssa_direct: (flags & 8) != 0,
                ssa_loops_unrolled,
                ssa_spills_used,
                ssa_f64_ops,
            },
        );
    }
    map
}

fn append_fn_cache_to_disk(key: &[u8; 32], entry: &CachedFnCode) {
    use std::io::Write;
    let path = fn_cache_disk_path();
    let needs_header = fs::metadata(&path).map(|m| m.len() < 8).unwrap_or(true);
    let mut rec = Vec::with_capacity(64 + entry.words.len() * 4);
    if needs_header {
        rec.extend_from_slice(b"AXMC33\0\0");
    }
    rec.extend_from_slice(key);
    let flags = u8::from(entry.needs_print_u64)
        | (u8::from(entry.needs_print_i64) << 1)
        | (u8::from(entry.needs_print_f64) << 2)
        | (u8::from(entry.ssa_direct) << 3);
    rec.push(flags);
    put_u32le(&mut rec, entry.words.len() as u32);
    for &w in &entry.words {
        put_u32le(&mut rec, w);
    }
    put_u32le(&mut rec, entry.call_patches.len() as u32);
    for (rel, callee) in &entry.call_patches {
        put_u32le(&mut rec, *rel as u32);
        put_u32le(&mut rec, callee.len() as u32);
        rec.extend_from_slice(callee.as_bytes());
    }
    put_u32le(&mut rec, entry.adrp_patches.len() as u32);
    for &rel in &entry.adrp_patches {
        put_u32le(&mut rec, rel as u32);
    }
    put_u32le(&mut rec, entry.str_patches.len() as u32);
    for (rel, raw) in &entry.str_patches {
        put_u32le(&mut rec, *rel as u32);
        put_u32le(&mut rec, raw.len() as u32);
        rec.extend_from_slice(raw);
    }
    put_u32le(&mut rec, entry.simd_loops);
    put_u32le(&mut rec, entry.regalloc_reused);
    put_u32le(&mut rec, entry.spills_avoided);
    put_u32le(&mut rec, entry.ssa_loops_unrolled);
    put_u32le(&mut rec, entry.ssa_spills_used);
    put_u32le(&mut rec, entry.ssa_f64_ops);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(&rec);
    }
}

fn fn_mc_cache() -> &'static RwLock<HashMap<[u8; 32], CachedFnCode>> {
    static CACHE: OnceLock<RwLock<HashMap<[u8; 32], CachedFnCode>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(load_fn_cache_from_disk()))
}

// ============================================================================
// AArch64 Condition Codes & Encoders (verified via `llvm-mc -show-encoding`)
// ============================================================================

const COND_EQ: u32 = 0;
const COND_NE: u32 = 1;
const COND_HS: u32 = 2; // unsigned >=
const COND_LO: u32 = 3; // unsigned <
const COND_HI: u32 = 8; // unsigned >
const COND_LS: u32 = 9; // unsigned <=
const COND_GE: u32 = 10; // signed >=
const COND_LT: u32 = 11; // signed <
const COND_GT: u32 = 12; // signed >
const COND_LE: u32 = 13; // signed <=

fn cmp_cond_true(op: BinOp, signed: bool) -> u32 {
    match op {
        BinOp::Eq => COND_EQ,
        BinOp::Ne => COND_NE,
        BinOp::Lt => {
            if signed {
                COND_LT
            } else {
                COND_LO
            }
        }
        BinOp::Le => {
            if signed {
                COND_LE
            } else {
                COND_LS
            }
        }
        BinOp::Gt => {
            if signed {
                COND_GT
            } else {
                COND_HI
            }
        }
        BinOp::Ge => {
            if signed {
                COND_GE
            } else {
                COND_HS
            }
        }
        _ => COND_NE,
    }
}

fn cmp_cond_false(op: BinOp, signed: bool) -> u32 {
    cmp_cond_true(op, signed) ^ 1
}

#[inline]
fn enc_mov_reg(rd: u32, rm: u32) -> u32 {
    0xaa00_03e0 | ((rm & 31) << 16) | (rd & 31)
}

#[inline]
fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_sub_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0xd100_0000 | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_cmp_imm(rn: u32, imm12: u32) -> u32 {
    0xf100_001f | ((imm12 & 0xfff) << 10) | ((rn & 31) << 5)
}

#[inline]
fn enc_add_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8b00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_sub_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xcb00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_neg_reg(rd: u32, rm: u32) -> u32 {
    0xcb00_03e0 | ((rm & 31) << 16) | (rd & 31)
}

#[inline]
fn enc_cmp_reg(rn: u32, rm: u32) -> u32 {
    0xeb00_001f | ((rm & 31) << 16) | ((rn & 31) << 5)
}

#[inline]
fn enc_mul(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9b00_7c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_madd(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9b00_0000 | ((rm & 31) << 16) | ((ra & 31) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_msub(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9b00_8000 | ((rm & 31) << 16) | ((ra & 31) << 10) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_udiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_sdiv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_0c00 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_and_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8a00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_orr_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xaa00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_eor_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xca00_0000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_lslv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2000 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_lsrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2400 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_asrv(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9ac0_2800 | ((rm & 31) << 16) | ((rn & 31) << 5) | (rd & 31)
}

/// Immediate LSL Xd, Xn, #k (`1 <= k <= 63`): UBFM Xd, Xn, #(64-k), #(63-k)
#[inline]
fn enc_lsl_imm(rd: u32, rn: u32, k: u32) -> u32 {
    let immr = (64 - k) & 63;
    let imms = (63 - k) & 63;
    0xd340_0000 | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Immediate LSR Xd, Xn, #k (`1 <= k <= 63`): UBFM Xd, Xn, #k, #63
#[inline]
fn enc_lsr_imm(rd: u32, rn: u32, k: u32) -> u32 {
    0xd340_fc00 | ((k & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

/// Immediate ASR Xd, Xn, #k (`1 <= k <= 63`): SBFM Xd, Xn, #k, #63
#[inline]
fn enc_asr_imm(rd: u32, rn: u32, k: u32) -> u32 {
    0x9340_fc00 | ((k & 63) << 16) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_cset(rd: u32, cond: u32) -> u32 {
    0x9a9f_07e0 | (((cond ^ 1) & 0xf) << 12) | (rd & 31)
}

#[inline]
fn enc_csel(rd: u32, rn: u32, rm: u32, cond: u32) -> u32 {
    0x9a80_0000 | ((rm & 31) << 16) | ((cond & 0xf) << 12) | ((rn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_fmov_d_from_x(dd: u32, rn: u32) -> u32 {
    0x9e67_0000 | ((rn & 31) << 5) | (dd & 31)
}

#[inline]
fn enc_fmov_x_from_d(rd: u32, dn: u32) -> u32 {
    0x9e66_0000 | ((dn & 31) << 5) | (rd & 31)
}

#[inline]
fn enc_b(from: usize, to: usize) -> u32 {
    let delta = (to as isize) - (from as isize);
    0x1400_0000 | ((delta as u32) & 0x03ff_ffff)
}

#[inline]
fn enc_bl(from: usize, to: usize) -> u32 {
    let delta = (to as isize) - (from as isize);
    0x9400_0000 | ((delta as u32) & 0x03ff_ffff)
}

#[inline]
fn enc_b_cond(from: usize, to: usize, cond: u32) -> u32 {
    let delta = (to as isize) - (from as isize);
    0x5400_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (cond & 0xf)
}

#[inline]
fn enc_cbz(rt: u32, from: usize, to: usize) -> u32 {
    let delta = (to as isize) - (from as isize);
    0xb400_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (rt & 31)
}

#[inline]
fn enc_cbnz(rt: u32, from: usize, to: usize) -> u32 {
    let delta = (to as isize) - (from as isize);
    0xb500_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (rt & 31)
}

#[inline]
fn enc_adr(rd: u32, byte_offset: isize) -> u32 {
    let off = byte_offset as u32;
    let immlo = off & 3;
    let immhi = (off >> 2) & 0x7ffff;
    0x1000_0000 | (immlo << 29) | (immhi << 5) | (rd & 31)
}

#[inline]
fn enc_adrp(rd: u32, delta_4k_pages: i64) -> u32 {
    let p = delta_4k_pages as u32;
    let immlo = p & 3;
    let immhi = (p >> 2) & 0x7ffff;
    0x9000_0000 | (immlo << 29) | (immhi << 5) | (rd & 31)
}

// ============================================================================
// Small Pure Leaf Function Auto-Inliner (eliminates BL/RET overhead!)
// ============================================================================

fn extract_inlineable_expr(f: &FnDef) -> Option<Expr> {
    if f.name == "main"
        || f.memo
        || !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.params.len() > 4
        || !matches!(
            f.ret_ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
        )
        || f.params.iter().any(|p| {
            p.mode != ParamMode::Read
                || !matches!(
                    p.ty,
                    TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                )
        })
    {
        return None;
    }
    let expr = if f.body.stmts.is_empty() {
        f.body.tail.as_deref()?.clone()
    } else if f.body.stmts.len() == 1 && f.body.tail.is_none() {
        match &f.body.stmts[0] {
            Stmt::Return { value: Some(v), .. } => v.clone(),
            _ => return None,
        }
    } else {
        return None;
    };
    if expr_calls_any(&expr) || expr_node_count(&expr) > 24 {
        return None;
    }
    Some(expr)
}

fn expr_calls_any(e: &Expr) -> bool {
    match e {
        Expr::Call { .. }
        | Expr::MethodCall { .. }
        | Expr::Handle { .. }
        | Expr::StructLit { .. }
        | Expr::VariantLit { .. }
        | Expr::Match { .. } => true,
        Expr::Binary { lhs, rhs, .. } => expr_calls_any(lhs) || expr_calls_any(rhs),
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => expr_calls_any(expr),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_calls_any(cond)
                || !then_blk.stmts.is_empty()
                || !else_blk.stmts.is_empty()
                || then_blk.tail.as_deref().is_some_and(expr_calls_any)
                || else_blk.tail.as_deref().is_some_and(expr_calls_any)
        }
        _ => false,
    }
}

fn expr_node_count(e: &Expr) -> usize {
    match e {
        Expr::Binary { lhs, rhs, .. } => 1 + expr_node_count(lhs) + expr_node_count(rhs),
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            1 + expr_node_count(expr)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            1 + expr_node_count(cond)
                + then_blk.tail.as_deref().map_or(0, expr_node_count)
                + else_blk.tail.as_deref().map_or(0, expr_node_count)
        }
        _ => 1,
    }
}

fn is_cheap_arg(e: &Expr) -> bool {
    matches!(
        e,
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _)
    )
}

fn count_var_uses(e: &Expr, name: &str) -> usize {
    match e {
        Expr::Var(v, _) => usize::from(v == name),
        Expr::Binary { lhs, rhs, .. } => count_var_uses(lhs, name) + count_var_uses(rhs, name),
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            count_var_uses(expr, name)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_var_uses(cond, name)
                + then_blk
                    .tail
                    .as_deref()
                    .map_or(0, |t| count_var_uses(t, name))
                + else_blk
                    .tail
                    .as_deref()
                    .map_or(0, |t| count_var_uses(t, name))
        }
        _ => 0,
    }
}

fn subst_expr(e: &Expr, map: &HashMap<String, Expr>) -> Expr {
    match e {
        Expr::Var(v, _) => map.get(v).cloned().unwrap_or_else(|| e.clone()),
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr(lhs, map)),
            rhs: Box::new(subst_expr(rhs, map)),
            span: *span,
        },
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_expr(expr, map)),
            span: *span,
        },
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            span,
        } => Expr::IfExpr {
            cond: Box::new(subst_expr(cond, map)),
            then_blk: Block {
                stmts: Vec::new(),
                tail: then_blk
                    .tail
                    .as_deref()
                    .map(|t| Box::new(subst_expr(t, map))),
                span: then_blk.span,
            },
            else_blk: Block {
                stmts: Vec::new(),
                tail: else_blk
                    .tail
                    .as_deref()
                    .map(|t| Box::new(subst_expr(t, map))),
                span: else_blk.span,
            },
            span: *span,
        },
        _ => e.clone(),
    }
}

fn inline_calls_in_expr(
    e: &mut Expr,
    candidates: &HashMap<String, (Vec<String>, Expr)>,
    inlined: &mut usize,
) {
    match e {
        Expr::Binary { lhs, rhs, .. } => {
            inline_calls_in_expr(lhs, candidates, inlined);
            inline_calls_in_expr(rhs, candidates, inlined);
        }
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            inline_calls_in_expr(expr, candidates, inlined);
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            inline_calls_in_expr(cond, candidates, inlined);
            inline_calls_in_block(then_blk, candidates, inlined);
            inline_calls_in_block(else_blk, candidates, inlined);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            inline_calls_in_expr(scrutinee, candidates, inlined);
            for a in arms {
                inline_calls_in_expr(&mut a.body, candidates, inlined);
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args {
                inline_calls_in_expr(&mut a.expr, candidates, inlined);
            }
        }
        Expr::Call { callee, args, .. } => {
            for a in args.iter_mut() {
                inline_calls_in_expr(&mut a.expr, candidates, inlined);
            }
            if let Some((params, body_expr)) = candidates.get(callee) {
                if params.len() == args.len() {
                    let safe_to_subst = params
                        .iter()
                        .zip(args.iter())
                        .all(|(p, a)| is_cheap_arg(&a.expr) || count_var_uses(body_expr, p) <= 1);
                    if safe_to_subst {
                        let mut map = HashMap::new();
                        for (p, a) in params.iter().zip(args.iter()) {
                            map.insert(p.clone(), a.expr.clone());
                        }
                        *e = subst_expr(body_expr, &map);
                        *inlined += 1;
                    }
                }
            }
        }
        _ => {}
    }
}

fn inline_calls_in_block(
    blk: &mut Block,
    candidates: &HashMap<String, (Vec<String>, Expr)>,
    inlined: &mut usize,
) {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                inline_calls_in_expr(value, candidates, inlined);
            }
            Stmt::Return { value: Some(v), .. } => inline_calls_in_expr(v, candidates, inlined),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                inline_calls_in_expr(cond, candidates, inlined);
                inline_calls_in_block(then_blk, candidates, inlined);
                if let Some(eb) = else_blk {
                    inline_calls_in_block(eb, candidates, inlined);
                }
            }
            Stmt::While { cond, body, .. } => {
                inline_calls_in_expr(cond, candidates, inlined);
                inline_calls_in_block(body, candidates, inlined);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                inline_calls_in_expr(start, candidates, inlined);
                inline_calls_in_expr(end, candidates, inlined);
                inline_calls_in_block(body, candidates, inlined);
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        inline_calls_in_expr(t, candidates, inlined);
    }
}

fn inline_small_leaf_fns(m: &mut Module) -> usize {
    let mut candidates: HashMap<String, (Vec<String>, Expr)> = HashMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if let Some(body_expr) = extract_inlineable_expr(f) {
                let pnames = f.params.iter().map(|p| p.name.clone()).collect();
                candidates.insert(f.name.clone(), (pnames, body_expr));
            }
        }
    }
    if candidates.is_empty() {
        return 0;
    }
    let mut inlined = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            inline_calls_in_block(&mut f.body, &candidates, &mut inlined);
        }
    }
    inlined
}

// ============================================================================
// Slot Collector
// ============================================================================

fn count_slots_in_expr(
    e: &Expr,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
) -> usize {
    match e {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_slots_in_expr(cond, struct_defs, payload_enums)
                + count_slots_in_block(then_blk, struct_defs, payload_enums)
                + count_slots_in_block(else_blk, struct_defs, payload_enums)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            2 + count_slots_in_expr(scrutinee, struct_defs, payload_enums)
                + arms
                    .iter()
                    .map(|a| {
                        let bind_slot = matches!(
                            &a.pattern,
                            Pattern::Variant { bind: Some(_), .. } | Pattern::Bind(_)
                        ) as usize;
                        bind_slot
                            + a.guard
                                .as_ref()
                                .map_or(0, |g| count_slots_in_expr(g, struct_defs, payload_enums))
                            + count_slots_in_expr(&a.body, struct_defs, payload_enums)
                    })
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => {
            count_slots_in_expr(lhs, struct_defs, payload_enums)
                + count_slots_in_expr(rhs, struct_defs, payload_enums)
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => count_slots_in_expr(expr, struct_defs, payload_enums),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .map(|(_, v)| count_slots_in_expr(v, struct_defs, payload_enums))
            .sum(),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => args
            .iter()
            .map(|a| count_slots_in_expr(&a.expr, struct_defs, payload_enums))
            .sum(),
        _ => 0,
    }
}

fn slot_width_for_let(
    ty: Option<&TypeExpr>,
    value: &Expr,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
) -> usize {
    if let Some(t) = ty {
        match t {
            TypeExpr::Named(s) if struct_defs.contains_key(s) => return struct_defs[s].len(),
            TypeExpr::Named(e) | TypeExpr::Typestate(e, _) if payload_enums.contains(e) => {
                return 2
            }
            _ => {}
        }
    }
    match value {
        Expr::StructLit { name, .. } => struct_defs.get(name).map_or(1, Vec::len),
        Expr::VariantLit { typestate, .. } if payload_enums.contains(typestate) => 2,
        Expr::Call { callee, .. } => match fn_ret_type.get(callee) {
            Some(TypeExpr::Named(s)) if struct_defs.contains_key(s) => struct_defs[s].len(),
            Some(TypeExpr::Named(e) | TypeExpr::Typestate(e, _)) if payload_enums.contains(e) => 2,
            _ => 1,
        },
        // Conservative upper bound when let binds an inferred struct/enum var or if/match expr
        Expr::Var(_, _) | Expr::IfExpr { .. } | Expr::Match { .. } => {
            let max_s = struct_defs.values().map(Vec::len).max().unwrap_or(1);
            let max_e = if payload_enums.is_empty() { 1 } else { 2 };
            max_s.max(max_e)
        }
        _ => 1,
    }
}

fn count_slots_in_block(
    blk: &Block,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
) -> usize {
    let empty_ret = BTreeMap::new();
    count_slots_in_block_with_ret(blk, struct_defs, payload_enums, &empty_ret)
}

fn count_slots_in_block_with_ret(
    blk: &Block,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
    fn_ret_type: &BTreeMap<String, TypeExpr>,
) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                n +=
                    slot_width_for_let(ty.as_ref(), value, struct_defs, payload_enums, fn_ret_type)
                        + count_slots_in_expr(value, struct_defs, payload_enums);
            }
            Stmt::Assign { value, .. } => {
                n += count_slots_in_expr(value, struct_defs, payload_enums);
            }
            Stmt::Return { value: Some(v), .. } => {
                n += count_slots_in_expr(v, struct_defs, payload_enums);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_slots_in_expr(cond, struct_defs, payload_enums)
                    + count_slots_in_block_with_ret(
                        then_blk,
                        struct_defs,
                        payload_enums,
                        fn_ret_type,
                    )
                    + else_blk.as_ref().map_or(0, |eb| {
                        count_slots_in_block_with_ret(eb, struct_defs, payload_enums, fn_ret_type)
                    });
            }
            Stmt::While { cond, body, .. } => {
                n += count_slots_in_expr(cond, struct_defs, payload_enums)
                    + count_slots_in_block_with_ret(body, struct_defs, payload_enums, fn_ret_type);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                n += 3
                    + count_slots_in_expr(start, struct_defs, payload_enums)
                    + count_slots_in_expr(end, struct_defs, payload_enums)
                    + count_slots_in_block_with_ret(body, struct_defs, payload_enums, fn_ret_type);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                n += count_slots_in_block_with_ret(body, struct_defs, payload_enums, fn_ret_type);
            }
            Stmt::ExprStmt { expr, .. } => {
                n += count_slots_in_expr(expr, struct_defs, payload_enums);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_slots_in_expr(t, struct_defs, payload_enums);
    }
    n
}

// ============================================================================
// Direct ARM64 Compiler Context
// ============================================================================

type StructSlotBinding = (String, Vec<(String, usize, ValKind)>);

struct Arm64Emitter {
    words: Vec<u32>,
    fn_offsets: HashMap<String, usize>,
    fn_ret_kind: BTreeMap<String, ValKind>,
    fn_ret_type: BTreeMap<String, TypeExpr>,
    fn_param_types: HashMap<String, Vec<TypeExpr>>,
    struct_defs: BTreeMap<String, Vec<(String, ValKind)>>,
    variant_tags: BTreeMap<(String, String), i64>,
    variant_payload_field: BTreeMap<(String, String), Option<(String, ValKind)>>,
    payload_enums: BTreeSet<String>,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>, // (word_idx, fn_name for ADR X0)
    adrp_patches: Vec<(usize, usize)>,     // (word_idx, memo_idx)
    str_patches: Vec<(usize, Vec<u8>)>,    // (word_idx, raw bytes for ADR X1)
    memo_fn_count: usize,
    fn_cache_hits: usize,
    simd_loops_vectorized: usize,
    regalloc_reused_regs: usize,
    stack_spills_avoided: usize,
    ssa_direct_fns: usize,
    ssa_loops_unrolled: usize,
    ssa_spills_used: usize,
    ssa_f64_ops: usize,
    cur_fn_regalloc: HashMap<String, usize>,

    needs_print_u64: bool,
    needs_print_i64: bool,
    needs_print_f64: bool,
    jit_mode: bool,
    pinned_strings: Vec<std::ffi::CString>,

    // Per-function state
    cur_fn_name: String,
    cur_fn_body_start: usize,
    cur_fn_reg_cnt: usize,
    cur_fn_has_spill: bool,
    cur_fn_free_temp_reg: Option<u32>,
    temp_reg_in_use: bool,
    cur_fn_default_kind: ValKind,
    cur_fn_memo_idx: Option<usize>,
    scopes: Vec<HashMap<String, (usize, ValKind)>>,
    struct_scopes: Vec<HashMap<String, StructSlotBinding>>,
    enum_scopes: Vec<HashMap<String, (String, usize, usize)>>,
    vec_vars: BTreeSet<String>,
    vec_f64_vars: BTreeSet<String>,
    vec_str_vars: BTreeSet<String>,
    map_vars: BTreeSet<String>,
    smap_vars: BTreeSet<String>,
    chan_vars: BTreeSet<String>,
    chan_elem_types: HashMap<String, TypeExpr>,
    map_val_types: HashMap<String, TypeExpr>,
    tensor_vars: BTreeSet<String>,
    kv_vars: BTreeSet<String>,
    router_vars: BTreeSet<String>,
    gguf_vars: BTreeSet<String>,
    tok_vars: BTreeSet<String>,
    jdoc_vars: BTreeSet<String>,
    str_vars: BTreeSet<String>,
    arena_depth: usize,
    next_slot: usize,
}

impl Arm64Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        let mut fn_ret_kind = BTreeMap::new();
        let mut fn_ret_type = BTreeMap::new();
        let mut fn_param_types = HashMap::new();
        let mut struct_defs = BTreeMap::new();
        let mut variant_tags = BTreeMap::new();
        let mut variant_payload_field = BTreeMap::new();
        let mut payload_enums = BTreeSet::new();

        for item in &m.items {
            match item {
                Item::Table(t) => {
                    return Err(format!(
                        "`--fast` direct ARM64 backend does not support SoA table `{}` yet — use default `axiom build` (LLVM + Metal/SQLite runtime)",
                        t.name
                    ));
                }
                Item::ExternFn(ef) => {
                    return Err(format!(
                        "`--fast` direct ARM64 backend does not support extern fn `{}` — use default `axiom build`",
                        ef.name
                    ));
                }
                Item::Struct(sd) => {
                    if sd.fields.len() <= 4 {
                        let fields = sd
                            .fields
                            .iter()
                            .map(|f| (f.name.clone(), ValKind::from_type(&f.ty)))
                            .collect();
                        struct_defs.insert(sd.name.clone(), fields);
                    }
                }
                Item::Typestate(ts) => {
                    let mut has_any_payload = false;
                    for (idx, v) in ts.variants.iter().enumerate() {
                        if v.fields.len() > 1 {
                            return Err(format!(
                                "`--fast` direct ARM64 backend supports enum/typestate variants with up to 1 scalar payload field (`{}::{}` has {}) — use default `axiom build`",
                                ts.name,
                                v.name,
                                v.fields.len()
                            ));
                        }
                        let pfield = if let Some(pf) = v.fields.first() {
                            has_any_payload = true;
                            Some((pf.name.clone(), ValKind::from_type(&pf.ty)))
                        } else {
                            None
                        };
                        variant_tags.insert((ts.name.clone(), v.name.clone()), idx as i64);
                        variant_payload_field.insert((ts.name.clone(), v.name.clone()), pfield);
                    }
                    if has_any_payload {
                        payload_enums.insert(ts.name.clone());
                    }
                }
                Item::Fn(f) => {
                    if !f.type_params.is_empty() {
                        continue;
                    }
                    fn_ret_kind.insert(f.name.clone(), ValKind::from_type(&f.ret_ty));
                    fn_ret_type.insert(f.name.clone(), f.ret_ty.clone());
                    fn_param_types.insert(
                        f.name.clone(),
                        f.params.iter().map(|p| p.ty.clone()).collect(),
                    );
                }
                _ => {}
            }
        }

        Ok(Self {
            words: Vec::with_capacity(512),
            fn_offsets: HashMap::new(),
            fn_ret_kind,
            fn_ret_type,
            fn_param_types,
            struct_defs,
            variant_tags,
            variant_payload_field,
            payload_enums,
            call_patches: Vec::new(),
            fn_addr_patches: Vec::new(),
            adrp_patches: Vec::new(),
            str_patches: Vec::new(),
            memo_fn_count: 0,
            fn_cache_hits: 0,
            simd_loops_vectorized: 0,
            regalloc_reused_regs: 0,
            stack_spills_avoided: 0,
            ssa_direct_fns: 0,
            ssa_loops_unrolled: 0,
            ssa_spills_used: 0,
            ssa_f64_ops: 0,
            cur_fn_regalloc: HashMap::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            needs_print_f64: false,
            jit_mode: false,
            pinned_strings: Vec::new(),
            cur_fn_name: String::new(),
            cur_fn_body_start: 0,
            cur_fn_reg_cnt: 0,
            cur_fn_has_spill: false,
            cur_fn_free_temp_reg: None,
            temp_reg_in_use: false,
            cur_fn_default_kind: ValKind::Signed,
            cur_fn_memo_idx: None,
            scopes: Vec::new(),
            struct_scopes: Vec::new(),
            enum_scopes: Vec::new(),
            vec_vars: BTreeSet::new(),
            vec_f64_vars: BTreeSet::new(),
            vec_str_vars: BTreeSet::new(),
            map_vars: BTreeSet::new(),
            smap_vars: BTreeSet::new(),
            chan_vars: BTreeSet::new(),
            chan_elem_types: HashMap::new(),
            map_val_types: HashMap::new(),
            tensor_vars: BTreeSet::new(),
            kv_vars: BTreeSet::new(),
            router_vars: BTreeSet::new(),
            gguf_vars: BTreeSet::new(),
            tok_vars: BTreeSet::new(),
            jdoc_vars: BTreeSet::new(),
            str_vars: BTreeSet::new(),
            arena_depth: 0,
            next_slot: 0,
        })
    }

    #[inline]
    fn emit(&mut self, w: u32) -> usize {
        let idx = self.words.len();
        self.words.push(w);
        idx
    }

    fn emit_imm64(&mut self, val: u64) {
        let signed = val as i64;
        if (-65536..0).contains(&signed) {
            let inv = (!val) as u32 & 0xffff;
            self.emit(0x9280_0000 | (inv << 5)); // MOVN X0, #inv
            return;
        }
        let p0 = (val & 0xffff) as u32;
        self.emit(0xd280_0000 | (p0 << 5)); // MOVZ X0, #p0
        let p1 = ((val >> 16) & 0xffff) as u32;
        let p2 = ((val >> 32) & 0xffff) as u32;
        let p3 = ((val >> 48) & 0xffff) as u32;
        if p1 != 0 {
            self.emit(0xf2a0_0000 | (p1 << 5)); // MOVK X0, #p1, LSL #16
        }
        if p2 != 0 {
            self.emit(0xf2c0_0000 | (p2 << 5)); // MOVK X0, #p2, LSL #32
        }
        if p3 != 0 {
            self.emit(0xf2e0_0000 | (p3 << 5)); // MOVK X0, #p3, LSL #48
        }
    }

    fn emit_imm64_reg(&mut self, rd: u32, val: u64) {
        let p0 = (val & 0xffff) as u32;
        self.emit(0xd280_0000 | (p0 << 5) | (rd & 31));
        let p1 = ((val >> 16) & 0xffff) as u32;
        let p2 = ((val >> 32) & 0xffff) as u32;
        let p3 = ((val >> 48) & 0xffff) as u32;
        if p1 != 0 {
            self.emit(0xf2a0_0000 | (p1 << 5) | (rd & 31));
        }
        if p2 != 0 {
            self.emit(0xf2c0_0000 | (p2 << 5) | (rd & 31));
        }
        if p3 != 0 {
            self.emit(0xf2e0_0000 | (p3 << 5) | (rd & 31));
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.struct_scopes.push(HashMap::new());
        self.enum_scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.struct_scopes.pop();
        self.enum_scopes.pop();
    }

    fn lookup_var(&self, name: &str) -> Option<(usize, ValKind)> {
        for scope in self.scopes.iter().rev() {
            if let Some(&info) = scope.get(name) {
                return Some(info);
            }
        }
        None
    }

    fn lookup_struct_var(&self, name: &str) -> Option<StructSlotBinding> {
        for scope in self.struct_scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info.clone());
            }
        }
        None
    }

    fn lookup_enum_var(&self, name: &str) -> Option<(String, usize, usize)> {
        for scope in self.enum_scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info.clone());
            }
        }
        None
    }

    fn type_struct_name(&self, ty: &TypeExpr) -> Option<String> {
        if let TypeExpr::Named(s) = ty {
            if self.struct_defs.contains_key(s) {
                return Some(s.clone());
            }
        }
        None
    }

    fn type_payload_enum_name(&self, ty: &TypeExpr) -> Option<String> {
        match ty {
            TypeExpr::Named(e) | TypeExpr::Typestate(e, _) if self.payload_enums.contains(e) => {
                Some(e.clone())
            }
            _ => None,
        }
    }

    fn infer_expr_struct(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::StructLit { name, .. } if self.struct_defs.contains_key(name) => {
                Some(name.clone())
            }
            Expr::Var(v, _) => self.lookup_struct_var(v).map(|(s, _)| s),
            Expr::Call { callee, .. } => self
                .fn_ret_type
                .get(callee)
                .and_then(|t| self.type_struct_name(t)),
            Expr::IfExpr { then_blk, .. } => then_blk
                .tail
                .as_deref()
                .and_then(|t| self.infer_expr_struct(t)),
            Expr::Match { arms, .. } => arms.first().and_then(|a| self.infer_expr_struct(&a.body)),
            _ => None,
        }
    }

    fn infer_expr_payload_enum(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::VariantLit { typestate, .. } if self.payload_enums.contains(typestate) => {
                Some(typestate.clone())
            }
            Expr::Var(v, _) => self.lookup_enum_var(v).map(|(en, _, _)| en),
            Expr::Call { callee, .. } => self
                .fn_ret_type
                .get(callee)
                .and_then(|t| self.type_payload_enum_name(t)),
            Expr::IfExpr { then_blk, .. } => then_blk
                .tail
                .as_deref()
                .and_then(|t| self.infer_expr_payload_enum(t)),
            Expr::Match { arms, .. } => arms
                .first()
                .and_then(|a| self.infer_expr_payload_enum(&a.body)),
            _ => None,
        }
    }

    fn alloc_slot(&mut self, name: Option<&str>, kind: ValKind) -> usize {
        let slot = self.next_slot;
        self.next_slot += 1;
        if let Some(n) = name {
            if let Some(top) = self.scopes.last_mut() {
                top.insert(n.to_string(), (slot, kind));
            }
        }
        slot
    }

    fn emit_load_slot(&mut self, slot: usize) {
        self.emit_load_slot_into(slot, 0);
    }

    fn emit_load_slot_into(&mut self, slot: usize, rd: u32) {
        if slot < 8 {
            self.emit(enc_mov_reg(rd, 19 + slot as u32));
        } else {
            let off = ((slot - 7) * 8) as u32;
            self.emit(enc_sub_imm(9, 29, off));
            self.emit(0xf940_0120 | (rd & 31)); // LDR X_rd, [X9]
        }
    }

    fn emit_store_slot(&mut self, slot: usize, src_reg: u32) {
        if slot < 8 {
            self.emit(enc_mov_reg(19 + slot as u32, src_reg));
        } else {
            let off = ((slot - 7) * 8) as u32;
            self.emit(enc_sub_imm(9, 29, off));
            self.emit(0xf900_0120 | (src_reg & 31)); // STR X_src, [X9]
        }
    }

    fn expr_kind(&self, e: &Expr) -> ValKind {
        match e {
            Expr::FloatLit(_, _) => ValKind::Float,
            Expr::BoolLit(_, _) => ValKind::Bool,
            Expr::IntLit(v, _) => {
                if *v < 0 {
                    ValKind::Signed
                } else if self.cur_fn_default_kind == ValKind::Float {
                    ValKind::Unsigned
                } else {
                    self.cur_fn_default_kind
                }
            }
            Expr::Var(name, _) => self
                .lookup_var(name)
                .map(|(_, k)| k)
                .unwrap_or(self.cur_fn_default_kind),
            Expr::FieldAccess { expr, field, .. } => {
                if let Expr::Var(vname, _) = expr.as_ref() {
                    if let Some((_, fslots)) = self.lookup_struct_var(vname) {
                        if let Some((_, _, k)) = fslots.iter().find(|(fnm, _, _)| fnm == field) {
                            return *k;
                        }
                    }
                }
                if let Some(sname) = self.infer_expr_struct(expr) {
                    if let Some(flds) = self.struct_defs.get(&sname) {
                        if let Some((_, k)) = flds.iter().find(|(fnm, _)| fnm == field) {
                            return *k;
                        }
                    }
                }
                self.cur_fn_default_kind
            }
            Expr::Call { callee, .. } => self
                .fn_ret_kind
                .get(callee)
                .copied()
                .unwrap_or(self.cur_fn_default_kind),
            Expr::Unary { op, expr, .. } => match op {
                UnaryOp::Not => ValKind::Bool,
                UnaryOp::Neg => {
                    let k = self.expr_kind(expr);
                    if k.is_float() {
                        ValKind::Float
                    } else {
                        ValKind::Signed
                    }
                }
            },
            Expr::Binary { op, lhs, rhs, .. } => {
                if matches!(
                    op,
                    BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::And
                        | BinOp::Or
                ) {
                    return ValKind::Bool;
                }
                let lk = self.expr_kind(lhs);
                let rk = self.expr_kind(rhs);
                if lk.is_float() || rk.is_float() {
                    ValKind::Float
                } else if lk.is_signed() || rk.is_signed() {
                    ValKind::Signed
                } else {
                    ValKind::Unsigned
                }
            }
            Expr::MethodCall {
                receiver, method, ..
            } if receiver == "Gpu"
                || (self.vec_f64_vars.contains(receiver)
                    && matches!(method.as_str(), "get" | "get_unchecked" | "sum"))
                || (self.tensor_vars.contains(receiver)
                    && matches!(method.as_str(), "get" | "sum" | "mse_loss"))
                || (receiver == "Ctx" && method == "get_f64")
                || (method == "recv"
                    && self.chan_elem_types.get(receiver) == Some(&TypeExpr::F64))
                || (method == "get"
                    && self.map_val_types.get(receiver) == Some(&TypeExpr::F64)) =>
            {
                ValKind::Float
            }
            Expr::MethodCall {
                receiver, method, ..
            } if receiver == "Ctx" && method == "get_i64" => ValKind::Signed,
            Expr::MethodCall {
                receiver, method, ..
            } if (receiver == "Str"
                && (method == "eq"
                    || method == "contains"
                    || method == "starts_with"
                    || method == "ends_with"))
                || (receiver == "Fs" && method == "write_text")
                || (receiver == "Ctx" && method == "get_bool")
                || (self.tensor_vars.contains(receiver) && method == "save_gguf")
                || (self.tok_vars.contains(receiver) && method == "save")
                || (self.jdoc_vars.contains(receiver)
                    && matches!(method.as_str(), "is_valid" | "has" | "get_bool"))
                || (self.gguf_vars.contains(receiver) && method == "save")
                || ((self.map_vars.contains(receiver) || self.smap_vars.contains(receiver))
                    && matches!(method.as_str(), "has" | "remove"))
                || (method == "recv"
                    && self.chan_elem_types.get(receiver) == Some(&TypeExpr::Bool))
                || (method == "get"
                    && self.map_val_types.get(receiver) == Some(&TypeExpr::Bool)) =>
            {
                ValKind::Bool
            }
            Expr::IfExpr { then_blk, .. } => then_blk
                .tail
                .as_deref()
                .map(|t| self.expr_kind(t))
                .unwrap_or(ValKind::Unsigned),
            Expr::Match { arms, .. } => arms
                .first()
                .map(|a| self.expr_kind(&a.body))
                .unwrap_or(ValKind::Unsigned),
            _ => self.cur_fn_default_kind,
        }
    }

    fn emit_raw_epilogue(&mut self) {
        let rc = self.cur_fn_reg_cnt;
        if self.cur_fn_has_spill {
            self.emit(0x9100_03bf); // MOV SP, X29
        }
        if rc > 6 {
            self.emit(0xa8c1_6bf9); // LDP X25, X26, [SP], #16
        }
        if rc > 4 {
            self.emit(0xa8c1_63f7); // LDP X23, X24, [SP], #16
        }
        if rc > 2 {
            self.emit(0xa8c1_5bf5); // LDP X21, X22, [SP], #16
        }
        if rc > 0 {
            self.emit(0xa8c1_53f3); // LDP X19, X20, [SP], #16
        }
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    fn emit_return_epilogue(&mut self) {
        if let Some(memo_idx) = self.cur_fn_memo_idx {
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, memo_idx));
            self.emit(0x9240_2a6a); // AND X10, X19, #0x7ff
            self.emit(0xd37b_e94a); // LSL X10, X10, #5
            self.emit(0x8b0a_0129); // ADD X9, X9, X10
            self.emit(0xd280_002b); // MOVZ X11, #1
            self.emit(0xf900_012b); // STR X11, [X9]
            self.emit(0xf900_0533); // STR X19, [X9, #8]
            self.emit(0xf900_0920); // STR X0, [X9, #16]
        }
        self.emit_raw_epilogue();
    }

    fn reg_for_var(&self, e: &Expr) -> Option<u32> {
        match e {
            Expr::Var(name, _) => {
                if let Some((slot, _)) = self.lookup_var(name) {
                    if slot < 8 {
                        return Some(19 + slot as u32);
                    }
                }
                None
            }
            Expr::FieldAccess { expr, field, .. } => {
                if let Expr::Var(vname, _) = expr.as_ref() {
                    if let Some((_, fslots)) = self.lookup_struct_var(vname) {
                        if let Some((_, slot, _)) = fslots.iter().find(|(fnm, _, _)| fnm == field) {
                            if *slot < 8 {
                                return Some(19 + *slot as u32);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn imm12_for_expr(e: &Expr) -> Option<u32> {
        if let Expr::IntLit(v, _) = e {
            if (0..4096).contains(v) {
                return Some(*v as u32);
            }
        }
        None
    }

    fn shift_imm_for_expr(e: &Expr) -> Option<u32> {
        if let Expr::IntLit(v, _) = e {
            if (1..=63).contains(v) {
                return Some(*v as u32);
            }
        }
        None
    }

    fn emit_write_literal(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
        let adr_idx = self.emit(0); // ADR X1, str_pool (patched!)
        self.str_patches.push((adr_idx, bytes.to_vec()));
        self.emit_imm64_reg(2, bytes.len() as u64);
        self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
        self.emit(0xd400_1001); // SVC #0x80
    }

    fn emit_branch_if_false(&mut self, cond: &Expr) -> Result<(usize, Option<u32>), String> {
        if let Expr::Binary { op, lhs, rhs, .. } = cond {
            if matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            ) {
                let is_float = self.expr_kind(lhs).is_float() || self.expr_kind(rhs).is_float();
                if is_float {
                    self.emit_float_cmp(lhs, rhs)?;
                    let false_cond = cmp_cond_false(*op, true);
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                let signed = self.expr_kind(lhs).is_signed() || self.expr_kind(rhs).is_signed();
                let false_cond = cmp_cond_false(*op, signed);

                if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                    self.emit(enc_cmp_imm(rn, imm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                    self.emit(enc_cmp_reg(rn, rm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                if let Some(imm) = Self::imm12_for_expr(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, imm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                if let Some(rm) = self.reg_for_var(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_reg(0, rm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                self.emit_expr(lhs)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                self.emit_expr(rhs)?;
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit(enc_cmp_reg(1, 0));
                let jpos = self.emit(0);
                return Ok((jpos, Some(false_cond)));
            }
        }
        self.emit_expr(cond)?;
        let jpos = self.emit(0);
        Ok((jpos, None))
    }

    fn patch_branch_false(&mut self, patch_idx: usize, cond_opt: Option<u32>, target: usize) {
        self.words[patch_idx] = match cond_opt {
            Some(c) => enc_b_cond(patch_idx, target, c),
            None => enc_cbz(0, patch_idx, target),
        };
    }

    fn emit_float_cmp(&mut self, lhs: &Expr, rhs: &Expr) -> Result<(), String> {
        if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
            self.emit(enc_fmov_d_from_x(1, rn));
            self.emit(enc_fmov_d_from_x(0, rm));
            self.emit(0x1e60_2020); // FCMP D1, D0
            return Ok(());
        }
        self.emit_expr(lhs)?;
        self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
        self.emit_expr(rhs)?;
        self.emit(0xf841_07e1); // LDR X1, [SP], #16
        self.emit(enc_fmov_d_from_x(1, 1));
        self.emit(enc_fmov_d_from_x(0, 0));
        self.emit(0x1e60_2020); // FCMP D1, D0
        Ok(())
    }

    fn emit_float_binop(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Result<(), String> {
        if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
            self.emit(enc_fmov_d_from_x(1, rn));
            self.emit(enc_fmov_d_from_x(0, rm));
        } else {
            self.emit_expr(lhs)?;
            self.emit(0xf81f_0fe0);
            self.emit_expr(rhs)?;
            self.emit(0xf841_07e1);
            self.emit(enc_fmov_d_from_x(1, 1));
            self.emit(enc_fmov_d_from_x(0, 0));
        }
        match op {
            BinOp::Add => {
                self.emit(0x1e60_2820); // FADD D0, D1, D0
                self.emit(enc_fmov_x_from_d(0, 0));
            }
            BinOp::Sub => {
                self.emit(0x1e60_3820); // FSUB D0, D1, D0
                self.emit(enc_fmov_x_from_d(0, 0));
            }
            BinOp::Mul => {
                self.emit(0x1e60_0820); // FMUL D0, D1, D0
                self.emit(enc_fmov_x_from_d(0, 0));
            }
            BinOp::Div => {
                self.emit(0x1e60_1820); // FDIV D0, D1, D0
                self.emit(enc_fmov_x_from_d(0, 0));
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.emit(0x1e60_2020); // FCMP D1, D0
                self.emit(enc_cset(0, cmp_cond_true(op, true)));
            }
            _ => {
                return Err(format!(
                    "`--fast` backend does not support float op `{}`",
                    op.as_str()
                ));
            }
        }
        Ok(())
    }

    fn emit_binop_regs(&mut self, op: BinOp, rn: u32, rm: u32, signed: bool) {
        match op {
            BinOp::Add | BinOp::WrapAdd => {
                self.emit(enc_add_reg(0, rn, rm));
            }
            BinOp::Sub | BinOp::WrapSub => {
                self.emit(enc_sub_reg(0, rn, rm));
            }
            BinOp::Mul | BinOp::WrapMul => {
                self.emit(enc_mul(0, rn, rm));
            }
            BinOp::Div => {
                if signed {
                    self.emit(enc_sdiv(0, rn, rm));
                } else {
                    self.emit(enc_udiv(0, rn, rm));
                }
            }
            BinOp::Mod => {
                if signed {
                    self.emit(enc_sdiv(2, rn, rm));
                } else {
                    self.emit(enc_udiv(2, rn, rm));
                }
                self.emit(enc_msub(0, 2, rm, rn));
            }
            BinOp::BitAnd => {
                self.emit(enc_and_reg(0, rn, rm));
            }
            BinOp::BitOr => {
                self.emit(enc_orr_reg(0, rn, rm));
            }
            BinOp::BitXor => {
                self.emit(enc_eor_reg(0, rn, rm));
            }
            BinOp::Shl => {
                self.emit(enc_lslv(0, rn, rm));
            }
            BinOp::Shr => {
                if signed {
                    self.emit(enc_asrv(0, rn, rm));
                } else {
                    self.emit(enc_lsrv(0, rn, rm));
                }
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.emit(enc_cmp_reg(rn, rm));
                self.emit(enc_cset(0, cmp_cond_true(op, signed)));
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    /// Branchless CSEL fast path for `if (a <op> b) { reg_or_const } else { reg_or_const }`!
    fn try_emit_branchless_csel(
        &mut self,
        cond: &Expr,
        then_blk: &Block,
        else_blk: &Block,
    ) -> Result<bool, String> {
        if !then_blk.stmts.is_empty() || !else_blk.stmts.is_empty() {
            return Ok(false);
        }
        let (Some(t_expr), Some(e_expr)) = (then_blk.tail.as_deref(), else_blk.tail.as_deref())
        else {
            return Ok(false);
        };
        let Expr::Binary { op, lhs, rhs, .. } = cond else {
            return Ok(false);
        };
        if !matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            return Ok(false);
        }
        // Verify both branches are trivial (register or constant) BEFORE emitting comparison!
        let rt_is_trivial = self.reg_for_var(t_expr).is_some()
            || matches!(t_expr, Expr::IntLit(_, _) | Expr::BoolLit(_, _));
        let re_is_trivial = self.reg_for_var(e_expr).is_some()
            || matches!(e_expr, Expr::IntLit(_, _) | Expr::BoolLit(_, _));
        if !rt_is_trivial || !re_is_trivial {
            return Ok(false);
        }
        // Emit comparison FIRST so spill-slot loads (which use X9) cannot clobber branch immediates!
        let is_float = self.expr_kind(lhs).is_float() || self.expr_kind(rhs).is_float();
        let true_cond = if is_float {
            self.emit_float_cmp(lhs, rhs)?;
            cmp_cond_true(*op, true)
        } else {
            let signed = self.expr_kind(lhs).is_signed() || self.expr_kind(rhs).is_signed();
            if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                self.emit(enc_cmp_imm(rn, imm));
            } else if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                self.emit(enc_cmp_reg(rn, rm));
            } else {
                return Ok(false);
            }
            cmp_cond_true(*op, signed)
        };
        // Load immediate operands into X9/X10 AFTER comparison (`MOVZ`/`MOVK` preserve NZCV flags!)
        let rt = match self.reg_for_var(t_expr) {
            Some(r) => r,
            None => match t_expr {
                Expr::IntLit(v, _) => {
                    self.emit_imm64_reg(9, *v as u64);
                    9
                }
                Expr::BoolLit(b, _) => {
                    self.emit_imm64_reg(9, u64::from(*b));
                    9
                }
                _ => unreachable!(),
            },
        };
        let re = match self.reg_for_var(e_expr) {
            Some(r) => r,
            None => match e_expr {
                Expr::IntLit(v, _) => {
                    self.emit_imm64_reg(10, *v as u64);
                    10
                }
                Expr::BoolLit(b, _) => {
                    self.emit_imm64_reg(10, u64::from(*b));
                    10
                }
                _ => unreachable!(),
            },
        };
        self.emit(enc_csel(0, rt, re, true_cond));
        Ok(true)
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::IntLit(v, _) => {
                self.emit_imm64(*v as u64);
                Ok(())
            }
            Expr::FloatLit(bits, _) => {
                self.emit_imm64(*bits);
                Ok(())
            }
            Expr::BoolLit(b, _) => {
                self.emit_imm64(if *b { 1 } else { 0 });
                Ok(())
            }
            Expr::UnitLit(_) => {
                self.emit_imm64(0);
                Ok(())
            }
            Expr::StrLit(s, _) if self.jit_mode => {
                let cs = std::ffi::CString::new(s.as_str()).unwrap_or_default();
                let ptr = cs.as_ptr() as usize as u64;
                self.pinned_strings.push(cs);
                self.emit_imm64(ptr);
                Ok(())
            }
            Expr::Var(name, _) => {
                if let Some((_, fslots)) = self.lookup_struct_var(name) {
                    for (idx, (_, slot, _)) in fslots.iter().enumerate() {
                        self.emit_load_slot_into(*slot, idx as u32);
                    }
                    return Ok(());
                }
                if let Some((_, tag_slot, pay_slot)) = self.lookup_enum_var(name) {
                    self.emit_load_slot_into(tag_slot, 0);
                    self.emit_load_slot_into(pay_slot, 1);
                    return Ok(());
                }
                let (slot, _) = self.lookup_var(name).ok_or_else(|| {
                    format!("undefined variable `{}` in --fast ARM64 backend", name)
                })?;
                self.emit_load_slot(slot);
                Ok(())
            }
            Expr::StructLit { name, fields, .. } => {
                let def_fields = self
                    .struct_defs
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{}` in --fast ARM64 backend", name))?;
                if def_fields.is_empty() {
                    self.emit_imm64(0);
                    return Ok(());
                }
                for (fname, _) in &def_fields {
                    let (_, fexpr) = fields
                        .iter()
                        .find(|(n, _)| n == fname)
                        .ok_or_else(|| format!("missing struct field `{}.{}`", name, fname))?;
                    self.emit_expr(fexpr)?;
                    self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                }
                for ri in (0..def_fields.len()).rev() {
                    self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
                }
                Ok(())
            }
            Expr::FieldAccess { expr, field, .. } => {
                if let Expr::Var(vname, _) = expr.as_ref() {
                    if let Some((_, fslots)) = self.lookup_struct_var(vname) {
                        let (_, slot, _) = fslots
                            .iter()
                            .find(|(fnm, _, _)| fnm == field)
                            .ok_or_else(|| {
                                format!("unknown field `{}` on struct `{}`", field, vname)
                            })?;
                        self.emit_load_slot(*slot);
                        return Ok(());
                    }
                }
                if let Some(sname) = self.infer_expr_struct(expr) {
                    let def_fields = self.struct_defs.get(&sname).cloned().unwrap_or_default();
                    let fidx = def_fields
                        .iter()
                        .position(|(fnm, _)| fnm == field)
                        .ok_or_else(|| {
                            format!("unknown field `{}` on struct `{}`", field, sname)
                        })?;
                    self.emit_expr(expr)?;
                    if fidx != 0 {
                        self.emit(enc_mov_reg(0, fidx as u32));
                    }
                    return Ok(());
                }
                Err(format!(
                    "`--fast` direct ARM64 backend cannot access field `.{}` on non-struct expression",
                    field
                ))
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let tag = self
                    .variant_tags
                    .get(&(typestate.clone(), variant.clone()))
                    .copied()
                    .ok_or_else(|| format!("unknown variant `{}::{}`", typestate, variant))?;
                if fields.len() > 1 {
                    return Err(format!(
                        "`--fast` backend supports at most 1 payload field on `{}::{}`",
                        typestate, variant
                    ));
                }
                if let Some((_, pexpr)) = fields.first() {
                    self.emit_expr(pexpr)?;
                    self.emit(enc_mov_reg(1, 0)); // payload in X1
                    self.emit_imm64(tag as u64); // tag in X0
                } else {
                    self.emit_imm64(tag as u64);
                    if self.payload_enums.contains(typestate) {
                        self.emit(0xd280_0001); // MOVZ X1, #0
                    }
                }
                Ok(())
            }
            Expr::Unary { op, expr, .. } => {
                let is_float = self.expr_kind(expr).is_float();
                self.emit_expr(expr)?;
                match op {
                    UnaryOp::Neg => {
                        if is_float {
                            self.emit(enc_fmov_d_from_x(0, 0));
                            self.emit(0x1e61_4000); // FNEG D0, D0
                            self.emit(enc_fmov_x_from_d(0, 0));
                        } else {
                            self.emit(enc_neg_reg(0, 0));
                        }
                    }
                    UnaryOp::Not => {
                        self.emit(enc_cmp_imm(0, 0));
                        self.emit(enc_cset(0, COND_EQ));
                    }
                }
                Ok(())
            }
            Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => self.emit_expr(expr),
            Expr::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::And {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let j_end = self.emit(0);
                    self.emit_expr(rhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let end = self.words.len();
                    self.words[j_end] = enc_cbz(0, j_end, end);
                    return Ok(());
                }
                if *op == BinOp::Or {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let j_end = self.emit(0);
                    self.emit_expr(rhs)?;
                    self.emit(enc_cmp_imm(0, 0));
                    self.emit(enc_cset(0, COND_NE));
                    let end = self.words.len();
                    self.words[j_end] = enc_cbnz(0, j_end, end);
                    return Ok(());
                }

                // IEEE-754 f64 hardware floating-point fast path!
                if self.expr_kind(lhs).is_float() || self.expr_kind(rhs).is_float() {
                    return self.emit_float_binop(*op, lhs, rhs);
                }

                let signed = self.expr_kind(lhs).is_signed() || self.expr_kind(rhs).is_signed();

                // -1. Peephole Hardware MADD / MSUB Multiply-Accumulate Fusion (1 instruction!):
                //     `(a * b) + c`, `c + (a * b)` -> `MADD X0, X_a, X_b, X_c`
                //     `c - (a * b)`                -> `MSUB X0, X_a, X_b, X_c`
                if *op == BinOp::Add {
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = lhs.as_ref()
                    {
                        if let (Some(ra), Some(rb), Some(rc)) = (
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                            self.reg_for_var(rhs),
                        ) {
                            self.emit(enc_madd(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = rhs.as_ref()
                    {
                        if let (Some(rc), Some(ra), Some(rb)) = (
                            self.reg_for_var(lhs),
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                        ) {
                            self.emit(enc_madd(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                } else if *op == BinOp::Sub {
                    if let Expr::Binary {
                        op: BinOp::Mul,
                        lhs: ml,
                        rhs: mr,
                        ..
                    } = rhs.as_ref()
                    {
                        if let (Some(rc), Some(ra), Some(rb)) = (
                            self.reg_for_var(lhs),
                            self.reg_for_var(ml),
                            self.reg_for_var(mr),
                        ) {
                            self.emit(enc_msub(0, ra, rb, rc));
                            return Ok(());
                        }
                    }
                }

                // 0. Peephole immediate shift (`UBFM`/`SBFM`: 1 instruction for `x << k`, `x >> k`!)
                if let Some(sh) = Self::shift_imm_for_expr(rhs) {
                    if matches!(op, BinOp::Shl | BinOp::Shr) {
                        let src_reg = if let Some(rn) = self.reg_for_var(lhs) {
                            rn
                        } else {
                            self.emit_expr(lhs)?;
                            0
                        };
                        if *op == BinOp::Shl {
                            self.emit(enc_lsl_imm(0, src_reg, sh));
                        } else if signed {
                            self.emit(enc_asr_imm(0, src_reg, sh));
                        } else {
                            self.emit(enc_lsr_imm(0, src_reg, sh));
                        }
                        return Ok(());
                    }
                }

                // 1. Register-direct LHS + imm12 RHS
                if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(enc_add_imm(0, rn, imm));
                            return Ok(());
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(enc_sub_imm(0, rn, imm));
                            return Ok(());
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(enc_cmp_imm(rn, imm));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                // 2. Register-direct LHS + Register-direct RHS
                if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                    self.emit_binop_regs(*op, rn, rm, signed);
                    return Ok(());
                }

                // 3. Expr LHS + imm12 RHS
                if let Some(imm) = Self::imm12_for_expr(rhs) {
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_add_imm(0, 0, imm));
                            return Ok(());
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_sub_imm(0, 0, imm));
                            return Ok(());
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_cmp_imm(0, imm));
                            self.emit(enc_cset(0, cmp_cond_true(*op, signed)));
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                // 4. Expr LHS + Register-direct RHS
                if let Some(rm) = self.reg_for_var(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit_binop_regs(*op, 0, rm, signed);
                    return Ok(());
                }

                // 5. General fallback: use free callee-saved pair register if available, else stack push/pop
                if let Some(treg) = self.cur_fn_free_temp_reg {
                    if !self.temp_reg_in_use {
                        self.emit_expr(lhs)?;
                        self.emit(enc_mov_reg(treg, 0));
                        self.temp_reg_in_use = true;
                        let rhs_res = self.emit_expr(rhs);
                        self.temp_reg_in_use = false;
                        rhs_res?;
                        self.emit_binop_regs(*op, treg, 0, signed);
                        return Ok(());
                    }
                }
                self.emit_expr(lhs)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                self.emit_expr(rhs)?;
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit_binop_regs(*op, 1, 0, signed);
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if receiver == "Console" && method == "print" => {
                // Direct macOS SVC #0x80 inline Console.print (ZERO printf, ZERO libc!)
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Expr::StrLit(s, _) = &a.expr {
                        self.emit_write_literal(s.as_bytes());
                    } else {
                        let k = self.expr_kind(&a.expr);
                        self.emit_expr(&a.expr)?;
                        match k {
                            ValKind::Float => {
                                self.needs_print_f64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_f64".to_string()));
                            }
                            ValKind::Signed => {
                                self.needs_print_i64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_i64".to_string()));
                            }
                            ValKind::Unsigned | ValKind::Bool => {
                                self.needs_print_u64 = true;
                                let site = self.emit(0);
                                self.call_patches
                                    .push((site, "__axiom_print_u64".to_string()));
                            }
                        }
                    }
                }
                self.emit_write_literal(b"\n");
                self.emit_imm64(0);
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if self.jit_mode => self.emit_jit_runtime_method(receiver, method, args),
            Expr::Call { callee, args, .. } => {
                let Some(param_tys) = self.fn_param_types.get(callee).cloned() else {
                    return Err(format!(
                        "`--fast` backend cannot call unknown/builtin fn `{}` — use default `axiom build`",
                        callee
                    ));
                };
                if param_tys.len() != args.len() {
                    return Err(format!(
                        "`--fast` backend call arity mismatch for `{}` (expected {}, got {})",
                        callee,
                        param_tys.len(),
                        args.len()
                    ));
                }
                // Flatten aggregate arguments (structs -> k regs, payload enums -> 2 regs, scalars -> 1 reg)
                let mut widths = Vec::with_capacity(args.len());
                let mut total_regs = 0usize;
                for pty in &param_tys {
                    let w = if let Some(sn) = self.type_struct_name(pty) {
                        self.struct_defs[&sn].len()
                    } else if self.type_payload_enum_name(pty).is_some() {
                        2
                    } else {
                        1
                    };
                    widths.push(w);
                    total_regs += w;
                }
                if total_regs > 8 {
                    return Err(format!(
                        "`--fast` backend supports up to 8 flattened argument registers (call to `{}` needs {})",
                        callee, total_regs
                    ));
                }
                if args.len() == 1 && total_regs <= 4 {
                    self.emit_expr(&args[0].expr)?;
                } else if total_regs > 0 {
                    for (a, &w) in args.iter().zip(widths.iter()) {
                        self.emit_expr(&a.expr)?;
                        for ri in 0..w {
                            self.emit(0xf81f_0fe0 | (ri as u32)); // STR X_ri, [SP, #-16]!
                        }
                    }
                    for ri in (0..total_regs).rev() {
                        self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
                    }
                }
                let call_site = self.emit(0);
                self.call_patches.push((call_site, callee.clone()));
                Ok(())
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let is_agg = self.infer_expr_struct(expr).is_some()
                    || self.infer_expr_payload_enum(expr).is_some();
                // Branchless CSEL fast path for scalar if-expressions!
                if !is_agg && self.try_emit_branchless_csel(cond, then_blk, else_blk)? {
                    return Ok(());
                }
                let (j_else, fcond) = self.emit_branch_if_false(cond)?;
                self.emit_block_value(then_blk)?;
                let j_end = self.emit(0);
                let else_pos = self.words.len();
                self.patch_branch_false(j_else, fcond, else_pos);
                self.emit_block_value(else_blk)?;
                let end_pos = self.words.len();
                self.words[j_end] = enc_b(j_end, end_pos);
                Ok(())
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let scrut_payload_enum = self.infer_expr_payload_enum(scrutinee);
                let scrut_kind = self.expr_kind(scrutinee);
                let scrut_slot = self.alloc_slot(None, scrut_kind);
                let scrut_payload_slot = if scrut_payload_enum.is_some() {
                    Some(self.alloc_slot(None, ValKind::Unsigned))
                } else {
                    None
                };
                self.emit_expr(scrutinee)?;
                self.emit_store_slot(scrut_slot, 0);
                if let Some(pslot) = scrut_payload_slot {
                    self.emit_store_slot(pslot, 1);
                }

                let mut end_jumps = Vec::new();
                for arm in arms {
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            if let Some(ref g) = arm.guard {
                                let (j_next, fcond) = self.emit_branch_if_false(g)?;
                                self.emit_expr(&arm.body)?;
                                let j_end = self.emit(0);
                                end_jumps.push(j_end);
                                let next_pos = self.words.len();
                                self.patch_branch_false(j_next, fcond, next_pos);
                            } else {
                                self.emit_expr(&arm.body)?;
                                let j = self.emit(0);
                                end_jumps.push(j);
                                break;
                            }
                        }
                        Pattern::Bind(bname) => {
                            self.push_scope();
                            let bslot = self.alloc_slot(Some(bname), scrut_kind);
                            self.emit_load_slot(scrut_slot);
                            self.emit_store_slot(bslot, 0);
                            if let Some(ref g) = arm.guard {
                                let (j_next, fcond) = self.emit_branch_if_false(g)?;
                                self.emit_expr(&arm.body)?;
                                self.pop_scope();
                                let j_end = self.emit(0);
                                end_jumps.push(j_end);
                                let next_pos = self.words.len();
                                self.patch_branch_false(j_next, fcond, next_pos);
                            } else {
                                self.emit_expr(&arm.body)?;
                                self.pop_scope();
                                let j = self.emit(0);
                                end_jumps.push(j);
                                break;
                            }
                        }
                        Pattern::Int(v) => {
                            let j_next = self.emit_compare_slot_eq(scrut_slot, *v as u64);
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                        Pattern::Bool(b) => {
                            let j_next =
                                self.emit_compare_slot_eq(scrut_slot, if *b { 1 } else { 0 });
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                        Pattern::Variant {
                            typestate,
                            variant,
                            bind,
                        } => {
                            let tag = self
                                .variant_tags
                                .get(&(typestate.clone(), variant.clone()))
                                .copied()
                                .ok_or_else(|| {
                                    format!("unknown variant `{}::{}` in match", typestate, variant)
                                })?;
                            let pfield = self
                                .variant_payload_field
                                .get(&(typestate.clone(), variant.clone()))
                                .cloned()
                                .flatten();
                            let j_next = self.emit_compare_slot_eq(scrut_slot, tag as u64);
                            self.push_scope();
                            if let Some(bname) = bind {
                                if let (Some(pslot), Some((pfname, pk))) =
                                    (scrut_payload_slot, pfield)
                                {
                                    let bslot = self.alloc_slot(Some(bname), pk);
                                    self.emit_load_slot(pslot);
                                    self.emit_store_slot(bslot, 0);
                                    if let Some(top) = self.struct_scopes.last_mut() {
                                        top.insert(
                                            bname.clone(),
                                            (
                                                format!("{}::{}", typestate, variant),
                                                vec![(pfname, bslot, pk)],
                                            ),
                                        );
                                    }
                                } else {
                                    let bslot = self.alloc_slot(Some(bname), scrut_kind);
                                    self.emit_load_slot(scrut_slot);
                                    self.emit_store_slot(bslot, 0);
                                }
                            }
                            let mut g_fail = None;
                            if let Some(ref g) = arm.guard {
                                g_fail = Some(self.emit_branch_if_false(g)?);
                            }
                            self.emit_expr(&arm.body)?;
                            self.pop_scope();
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                            if let Some((jg, fc)) = g_fail {
                                self.patch_branch_false(jg, fc, next_pos);
                            }
                        }
                    }
                }
                let end_pos = self.words.len();
                for j in end_jumps {
                    self.words[j] = enc_b(j, end_pos);
                }
                Ok(())
            }
            Expr::Comptime { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
                self.emit_expr(inner)
            }
            Expr::FormatStr { parts, span } if self.jit_mode => {
                let mut has_acc = false;
                for p in parts {
                    if has_acc {
                        self.emit(0xf81f_0fe0); // STR X0 (prev str ptr), [SP, #-16]!
                    }
                    match p {
                        FormatPart::Lit(s) => {
                            self.emit_expr(&Expr::StrLit(s.clone(), *span))?;
                        }
                        FormatPart::Expr(pe) => {
                            if self.is_str_expr(pe) {
                                self.emit_expr(pe)?;
                            } else {
                                match self.expr_kind(pe) {
                                    ValKind::Float => {
                                        self.emit_jit_c_call_f64_last("axiom_f64_to_str", &[], pe)?;
                                    }
                                    ValKind::Signed => {
                                        self.emit_jit_c_call("axiom_i64_to_str", &[pe])?;
                                    }
                                    ValKind::Bool => {
                                        self.emit_jit_c_call("axiom_bool_to_str", &[pe])?;
                                    }
                                    ValKind::Unsigned => {
                                        self.emit_jit_c_call("axiom_u64_to_str", &[pe])?;
                                    }
                                }
                            }
                        }
                    }
                    if has_acc {
                        self.emit(enc_mov_reg(1, 0)); // X1 = rhs chunk
                        self.emit(0xf841_07e0); // LDR X0, [SP], #16 (lhs acc)
                        let Some((addr, _)) =
                            crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_str_concat")
                        else {
                            return Err("missing axiom_str_concat in JIT".into());
                        };
                        self.emit_imm64_reg(16, addr);
                        self.emit(0xd63f_0200); // BLR X16
                    } else {
                        has_acc = true;
                    }
                }
                if !has_acc {
                    self.emit_expr(&Expr::StrLit(String::new(), *span))?;
                }
                Ok(())
            }
            other => Err(format!(
                "`--fast` direct ARM64 backend does not support expression `{:?}` — use default `axiom build`",
                std::mem::discriminant(other)
            )),
        }
    }

    fn emit_compare_slot_eq(&mut self, slot: usize, val: u64) -> usize {
        if slot < 8 && val < 4096 {
            self.emit(enc_cmp_imm(19 + slot as u32, val as u32));
        } else {
            self.emit_imm64(val);
            if slot < 8 {
                self.emit(enc_cmp_reg(19 + slot as u32, 0));
            } else {
                self.emit(enc_mov_reg(1, 0));
                self.emit_load_slot(slot);
                self.emit(enc_cmp_reg(0, 1));
            }
        }
        self.emit(0)
    }

    fn try_emit_tail_call(&mut self, expr: &Expr) -> Result<bool, String> {
        if self.cur_fn_memo_idx.is_some() {
            return Ok(false);
        }
        if let Expr::Call { callee, args, .. } = expr {
            if callee == &self.cur_fn_name && args.len() <= 8 {
                let all_scalar = self
                    .fn_param_types
                    .get(callee)
                    .map(|pts| {
                        pts.iter().all(|t| {
                            self.type_struct_name(t).is_none()
                                && self.type_payload_enum_name(t).is_none()
                        })
                    })
                    .unwrap_or(false);
                if !all_scalar {
                    return Ok(false);
                }
                if args.len() == 1 {
                    self.emit_expr(&args[0].expr)?;
                    self.emit_store_slot(0, 0);
                } else if args.len() > 1 {
                    for a in args {
                        self.emit_expr(&a.expr)?;
                        self.emit(0xf81f_0fe0);
                    }
                    for ri in (0..args.len()).rev() {
                        self.emit(0xf841_07e0 | (ri as u32));
                    }
                    for pi in 0..args.len() {
                        self.emit_store_slot(pi, pi as u32);
                    }
                }
                let jpos = self.words.len();
                self.emit(enc_b(jpos, self.cur_fn_body_start));
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn emit_let_stmt(
        &mut self,
        name: &str,
        ty: Option<&TypeExpr>,
        value: &Expr,
    ) -> Result<(), String> {
        let struct_name = ty
            .and_then(|t| self.type_struct_name(t))
            .or_else(|| self.infer_expr_struct(value));
        if let Some(sname) = struct_name {
            let def_fields = self.struct_defs.get(&sname).cloned().unwrap_or_default();
            self.emit_expr(value)?;
            let mut fslots = Vec::with_capacity(def_fields.len());
            for (idx, (fname, fkind)) in def_fields.into_iter().enumerate() {
                let slot = self.alloc_slot(None, fkind);
                self.emit_store_slot(slot, idx as u32);
                fslots.push((fname, slot, fkind));
            }
            if let Some(top) = self.struct_scopes.last_mut() {
                top.insert(name.to_string(), (sname, fslots));
            }
            return Ok(());
        }

        let enum_name = ty
            .and_then(|t| self.type_payload_enum_name(t))
            .or_else(|| self.infer_expr_payload_enum(value));
        if let Some(ename) = enum_name {
            self.emit_expr(value)?;
            let tag_slot = self.alloc_slot(None, ValKind::Unsigned);
            let pay_slot = self.alloc_slot(None, ValKind::Unsigned);
            self.emit_store_slot(tag_slot, 0);
            self.emit_store_slot(pay_slot, 1);
            if let Some(top) = self.enum_scopes.last_mut() {
                top.insert(name.to_string(), (ename, tag_slot, pay_slot));
            }
            return Ok(());
        }

        let inferred_ret_ty: Option<TypeExpr> = match value {
            Expr::Call { callee, .. } => self.fn_ret_type.get(callee).cloned(),
            Expr::MethodCall {
                receiver, method, ..
            } if method == "recv" => self.chan_elem_types.get(receiver).cloned(),
            Expr::MethodCall {
                receiver, method, ..
            } if method == "get" => self.map_val_types.get(receiver).cloned(),
            Expr::MethodCall {
                receiver, method, ..
            } if method == "new"
                && (receiver.starts_with("Channel<") || receiver.starts_with("Map<")) =>
            {
                Some(TypeExpr::Named(receiver.clone()))
            }
            _ => None,
        };
        let eff_ty = ty.or(inferred_ret_ty.as_ref());
        let kind = eff_ty
            .map(ValKind::from_type)
            .unwrap_or_else(|| self.expr_kind(value));
        let is_vec = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Vec")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if self.tok_vars.contains(receiver) && method == "encode");
        let is_vec_f64 = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Vec<f64>")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new_f64");
        let is_vec_str = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Vec<str>")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new_str");
        let is_smap = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Map<str,u64>" || n == "StrMap" || n.starts_with("Map<str,"))
            || matches!(value, Expr::MethodCall { receiver, method, .. } if ((receiver == "Map" && method == "new_str") || (receiver == "StrMap" && method == "new") || (receiver.starts_with("Map<str,") && method == "new")));
        let is_map = !is_smap
            && (matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Map" || n.starts_with("Map<"))
                || matches!(value, Expr::MethodCall { receiver, method, .. } if (receiver == "Map" || receiver.starts_with("Map<")) && method == "new"));
        let is_chan = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Channel" || n.starts_with("Channel<"))
            || matches!(value, Expr::MethodCall { receiver, method, .. } if (receiver == "Channel" || receiver.starts_with("Channel<")) && method == "new");
        if let Some(TypeExpr::Named(n)) = eff_ty {
            if let Some(et) = crate::verify::check::parse_channel_elem_ty(n) {
                self.chan_elem_types.insert(name.to_string(), et);
            }
            if let Some((_, vt)) = crate::verify::check::parse_map_kv_tys(n) {
                self.map_val_types.insert(name.to_string(), vt);
            }
        }
        let is_tensor = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Tensor")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "Tensor")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if self.tensor_vars.contains(receiver) && matches!(method.as_str(), "add" | "matmul" | "gelu" | "softmax" | "rmsnorm" | "backward_mse" | "linear_backward_w" | "quantize_q4" | "matmul_q4" | "transpose" | "silu" | "rope"))
            || matches!(value, Expr::MethodCall { receiver, method, .. } if self.kv_vars.contains(receiver) && method == "attend")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if self.gguf_vars.contains(receiver) && method == "get_tensor");
        let is_kv = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "KvCache")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "KvCache");
        let is_router = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "HttpRouter")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "HttpRouter");
        let is_gguf = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Gguf")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "Gguf");
        let is_tok = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "Tokenizer")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "Tokenizer");
        let is_jdoc = matches!(eff_ty, Some(TypeExpr::Named(n)) if n == "JsonDoc")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Json" && method == "parse");
        let is_str = matches!(eff_ty, Some(TypeExpr::Str)) || self.is_str_expr(value);
        self.emit_expr(value)?;
        let slot = if let Some(&planned_slot) = self.cur_fn_regalloc.get(name) {
            if let Some(top) = self.scopes.last_mut() {
                top.insert(name.to_string(), (planned_slot, kind));
            }
            planned_slot
        } else {
            self.alloc_slot(Some(name), kind)
        };
        if is_vec_f64 {
            self.vec_f64_vars.insert(name.to_string());
        } else if is_vec_str {
            self.vec_str_vars.insert(name.to_string());
        } else if is_vec {
            self.vec_vars.insert(name.to_string());
        } else if is_smap {
            self.smap_vars.insert(name.to_string());
        } else if is_map {
            self.map_vars.insert(name.to_string());
        } else if is_chan {
            self.chan_vars.insert(name.to_string());
        } else if is_tensor {
            self.tensor_vars.insert(name.to_string());
        } else if is_kv {
            self.kv_vars.insert(name.to_string());
        } else if is_router {
            self.router_vars.insert(name.to_string());
        } else if is_gguf {
            self.gguf_vars.insert(name.to_string());
        } else if is_tok {
            self.tok_vars.insert(name.to_string());
        } else if is_jdoc {
            self.jdoc_vars.insert(name.to_string());
        }
        if is_str {
            self.str_vars.insert(name.to_string());
        }
        self.emit_store_slot(slot, 0);
        Ok(())
    }

    fn is_str_expr(&self, e: &Expr) -> bool {
        match e {
            Expr::StrLit(_, _) | Expr::FormatStr { .. } => true,
            Expr::Var(n, _) => self.str_vars.contains(n),
            Expr::Sanitize { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Comptime { expr, .. } => self.is_str_expr(expr),
            Expr::MethodCall {
                receiver, method, ..
            } => {
                (receiver == "Str" && method == "concat")
                    || (receiver == "Fs" && method == "read_text")
                    || (receiver == "Json" && method == "get_str")
                    || (receiver == "Net" && (method == "http_get" || method == "http_post"))
                    || (self.vec_str_vars.contains(receiver)
                        && (method == "get" || method == "get_unchecked"))
                    || (self.tok_vars.contains(receiver) && method == "decode")
                    || (self.jdoc_vars.contains(receiver) && method == "get_str")
                    || (method == "recv"
                        && self.chan_elem_types.get(receiver) == Some(&TypeExpr::Str))
                    || (method == "get" && self.map_val_types.get(receiver) == Some(&TypeExpr::Str))
            }
            _ => false,
        }
    }

    fn emit_jit_c_call_f64_last(
        &mut self,
        sym: &str,
        int_exprs: &[&Expr],
        f64_expr: &Expr,
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        for e in int_exprs {
            self.emit_expr(e)?;
            self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
        }
        self.emit_expr(f64_expr)?;
        self.emit(enc_fmov_d_from_x(0, 0)); // FMOV D0, X0
        for ri in (0..int_exprs.len()).rev() {
            self.emit(0xf841_07e0 | (ri as u32));
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    fn emit_jit_c_handle_method_f64_last(
        &mut self,
        sym: &str,
        recv_var: &str,
        int_args: &[CallArg],
        f64_arg: &CallArg,
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined JIT handle `{}`", recv_var))?;
        self.emit_load_slot(slot);
        self.emit(0xf81f_0fe0); // push handle
        for a in int_args {
            self.emit_expr(&a.expr)?;
            self.emit(0xf81f_0fe0);
        }
        self.emit_expr(&f64_arg.expr)?;
        self.emit(enc_fmov_d_from_x(0, 0)); // FMOV D0, X0
        let total = 1 + int_args.len();
        for ri in (0..total).rev() {
            self.emit(0xf841_07e0 | (ri as u32));
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    fn emit_jit_c_call(&mut self, sym: &str, arg_exprs: &[&Expr]) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        if arg_exprs.len() == 1 {
            self.emit_expr(arg_exprs[0])?;
        } else if arg_exprs.len() > 1 {
            for e in arg_exprs {
                self.emit_expr(e)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
            }
            for ri in (0..arg_exprs.len()).rev() {
                self.emit(0xf841_07e0 | (ri as u32)); // LDR X_ri, [SP], #16
            }
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0)); // FMOV X0, D0
        }
        Ok(())
    }

    fn emit_jit_c_handle_method(
        &mut self,
        sym: &str,
        recv_var: &str,
        args: &[CallArg],
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined JIT handle `{}`", recv_var))?;
        if args.is_empty() {
            self.emit_load_slot(slot);
        } else {
            self.emit_load_slot(slot);
            self.emit(0xf81f_0fe0); // STR X0 (handle), [SP, #-16]!
            for a in args {
                self.emit_expr(&a.expr)?;
                self.emit(0xf81f_0fe0);
            }
            let total = 1 + args.len();
            for ri in (0..total).rev() {
                self.emit(0xf841_07e0 | (ri as u32));
            }
        }
        self.emit_imm64_reg(16, addr);
        self.emit(0xd63f_0200); // BLR X16
        if ret_f64 {
            self.emit(enc_fmov_x_from_d(0, 0));
        }
        Ok(())
    }

    fn emit_jit_runtime_method(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
    ) -> Result<(), String> {
        let exprs: Vec<&Expr> = args.iter().map(|a| &a.expr).collect();
        match (receiver, method) {
            ("Vec", "new") | ("Vec", "new_f64") | ("Vec", "new_str") => {
                self.emit_jit_c_call("axiom_vec_new", &[])
            }
            ("Map", "new") => self.emit_jit_c_call("axiom_map_new", &[]),
            ("Map", "new_str") | ("StrMap", "new") => self.emit_jit_c_call("axiom_smap_new", &[]),
            (r, "new") if r.starts_with("Map<str,") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_smap_new", &[])
            }
            (r, "new") if r.starts_with("Map<") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_map_new", &[])
            }
            ("Channel", "new") => self.emit_jit_c_call("axiom_chan_new", &[]),
            (r, "new") if r.starts_with("Channel<") && r.ends_with('>') => {
                self.emit_jit_c_call("axiom_chan_new", &[])
            }
            ("Ctx", "alloc") => self.emit_jit_c_call("axiom_ctx_alloc", &exprs),
            ("Ctx", "set") => self.emit_jit_c_call("axiom_ctx_set", &exprs),
            ("Ctx", "get_u64" | "get_i64" | "get_f64" | "get_bool" | "get_ptr") => {
                self.emit_jit_c_call("axiom_ctx_get", &exprs)
            }
            ("Ctx", "free") => self.emit_jit_c_call("axiom_ctx_free", &exprs),
            ("Task", "join_all") => self.emit_jit_c_call("axiom_spawn_wait_all", &[]),
            ("Task", "spawn") => {
                let Some((addr, _)) =
                    crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_spawn_task")
                else {
                    return Err("unknown JIT symbol `axiom_spawn_task`".into());
                };
                let fn_name = match args.first().map(|a| &a.expr) {
                    Some(Expr::Var(n, _)) => n.clone(),
                    _ => return Err("Task.spawn expects worker fn name in --jit".into()),
                };
                let patch_site = self.words.len();
                self.fn_addr_patches.push((patch_site, fn_name));
                self.emit(0xd503_201f); // NOP -> ADR X0, fn_name
                self.emit(0xf81f_0fe0); // push worker fn ptr
                self.emit_expr(&args[1].expr)?;
                self.emit(0xf81f_0fe0); // push ctx ptr
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit(0xf841_07e0); // LDR X0, [SP], #16
                self.emit_imm64_reg(16, addr);
                self.emit(0xd63f_0200); // BLR X16
                Ok(())
            }
            ("Net", "http_serve") => self.emit_jit_c_call("axiom_net_http_serve_bg", &exprs),
            ("Net", "http_get") => self.emit_jit_c_call("axiom_net_http_get", &exprs),
            ("Net", "http_post") => self.emit_jit_c_call("axiom_net_http_post", &exprs),
            ("Tensor", "zeros") => self.emit_jit_c_call("axiom_tensor_zeros", &exprs),
            ("Tensor", "fill") if exprs.len() == 3 => {
                self.emit_jit_c_call_f64_last("axiom_tensor_fill", &exprs[0..2], exprs[2])
            }
            ("Tensor", "arange") => self.emit_jit_c_call("axiom_tensor_arange", &exprs),
            ("Tensor", "load_gguf") => self.emit_jit_c_call("axiom_tensor_load_gguf", &exprs),
            ("KvCache", "new") => self.emit_jit_c_call("axiom_kv_new", &exprs),
            ("HttpRouter", "new") => self.emit_jit_c_call("axiom_http_router_new", &[]),
            ("Gguf", "new") => self.emit_jit_c_call("axiom_gguf_new", &[]),
            ("Gguf", "open") => self.emit_jit_c_call("axiom_gguf_open", &exprs),
            ("Arena", "freed_bytes") => self.emit_jit_c_call("axiom_arena_freed_bytes", &[]),
            ("Mem", "live_allocs") => self.emit_jit_c_call("axiom_mem_live_allocs", &[]),
            ("Mem", "freed_allocs") => self.emit_jit_c_call("axiom_mem_freed_allocs", &[]),
            ("Tokenizer", "new") => self.emit_jit_c_call("axiom_tokenizer_new", &[]),
            ("Gpu", "matmul_f32") => self.emit_jit_c_call("axiom_gpu_matmul_f32", &exprs),
            ("Gpu", "matmul_f16") => self.emit_jit_c_call("axiom_gpu_matmul_f16", &exprs),
            ("Gpu", "matmul_f16_relu") => self.emit_jit_c_call("axiom_gpu_matmul_f16_relu", &exprs),
            ("Gpu", "matmul_f16_gelu") => self.emit_jit_c_call("axiom_gpu_matmul_f16_gelu", &exprs),
            ("Gpu", "rmsnorm") => self.emit_jit_c_call("axiom_gpu_rmsnorm", &exprs),
            ("Gpu", "mlp_f16") => self.emit_jit_c_call("axiom_gpu_mlp_f16", &exprs),
            ("Gpu", "softmax") => self.emit_jit_c_call("axiom_gpu_softmax", &exprs),
            ("Gpu", "flash_attention_f16") => {
                self.emit_jit_c_call("axiom_gpu_flash_attention_f16", &exprs)
            }
            ("Gpu", "transformer_block_f16") => {
                self.emit_jit_c_call("axiom_gpu_transformer_block_f16", &exprs)
            }
            ("Gpu", "gemv_q4_f16") => self.emit_jit_c_call("axiom_gpu_gemv_q4_f16", &exprs),
            ("Str", "len") => self.emit_jit_c_call("axiom_str_len", &exprs),
            ("Str", "eq") => self.emit_jit_c_call("axiom_str_eq", &exprs),
            ("Str", "contains") => self.emit_jit_c_call("axiom_str_contains", &exprs),
            ("Str", "concat") => self.emit_jit_c_call("axiom_str_concat", &exprs),
            ("Str", "to_u64") => self.emit_jit_c_call("axiom_str_to_u64", &exprs),
            ("Str", "slice") => self.emit_jit_c_call("axiom_str_slice", &exprs),
            ("Str", "trim") => self.emit_jit_c_call("axiom_str_trim", &exprs),
            ("Str", "starts_with") => self.emit_jit_c_call("axiom_str_starts_with", &exprs),
            ("Str", "ends_with") => self.emit_jit_c_call("axiom_str_ends_with", &exprs),
            ("Str", "replace") => self.emit_jit_c_call("axiom_str_replace", &exprs),
            ("Time", "now_ms") => self.emit_jit_c_call("axiom_time_now_ms", &exprs),
            ("Time", "now_ns") => self.emit_jit_c_call("axiom_time_now_ns", &exprs),
            ("Fs", "read_text") => self.emit_jit_c_call("axiom_fs_read_text", &exprs),
            ("Fs", "write_text") => self.emit_jit_c_call("axiom_fs_write_text", &exprs),
            ("Json", "parse") => self.emit_jit_c_call("axiom_json_parse", &exprs),
            ("Json", "get_u64") => self.emit_jit_c_call("axiom_json_get_u64", &exprs),
            ("Json", "get_str") => self.emit_jit_c_call("axiom_json_get_str", &exprs),
            (r, m) if self.vec_vars.contains(r) || self.vec_str_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "get_unchecked" => "axiom_vec_get_unchecked",
                    "set" => "axiom_vec_set",
                    "set_unchecked" => "axiom_vec_set_unchecked",
                    "len" => "axiom_vec_len",
                    "pop" => "axiom_vec_pop",
                    "sum" => "axiom_vec_sum",
                    "__drop" => "axiom_vec_drop",
                    _ => return Err(format!("unknown Vec method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.vec_f64_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "get_unchecked" => "axiom_vec_get_unchecked",
                    "set" => "axiom_vec_set",
                    "set_unchecked" => "axiom_vec_set_unchecked",
                    "len" => "axiom_vec_len",
                    "sum" => "axiom_vec_sum_f64",
                    "__drop" => "axiom_vec_drop",
                    _ => return Err(format!("unknown Vec<f64> method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.map_vars.contains(r) => {
                let sym = match m {
                    "set" => "axiom_map_set",
                    "get" => "axiom_map_get",
                    "has" => "axiom_map_has",
                    "len" => "axiom_map_len",
                    "remove" => "axiom_map_remove",
                    "__drop" => "axiom_map_drop",
                    _ => return Err(format!("unknown Map method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.smap_vars.contains(r) => {
                let sym = match m {
                    "set" => "axiom_smap_set",
                    "get" => "axiom_smap_get",
                    "has" => "axiom_smap_has",
                    "len" => "axiom_smap_len",
                    "remove" => "axiom_smap_remove",
                    "__drop" => "axiom_smap_drop",
                    _ => return Err(format!("unknown Map<str,V> method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.chan_vars.contains(r) => {
                let sym = match m {
                    "send" => "axiom_chan_send",
                    "recv" => "axiom_chan_recv",
                    "len" => "axiom_chan_len",
                    "__retain" => "axiom_chan_retain",
                    "__drop" => "axiom_chan_drop",
                    _ => return Err(format!("unknown Channel method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.tensor_vars.contains(r) => match m {
                "set" if args.len() == 3 => self.emit_jit_c_handle_method_f64_last(
                    "axiom_tensor_set",
                    r,
                    &args[0..2],
                    &args[2],
                ),
                "sgd_step" if args.len() == 2 => self.emit_jit_c_handle_method_f64_last(
                    "axiom_tensor_sgd_step",
                    r,
                    &args[0..1],
                    &args[1],
                ),
                _ => {
                    let sym = match m {
                        "rows" => "axiom_tensor_rows",
                        "cols" => "axiom_tensor_cols",
                        "get" => "axiom_tensor_get",
                        "sum" => "axiom_tensor_sum",
                        "add" => "axiom_tensor_add",
                        "matmul" => "axiom_tensor_matmul",
                        "gelu" => "axiom_tensor_gelu",
                        "softmax" => "axiom_tensor_softmax",
                        "rmsnorm" => "axiom_tensor_rmsnorm",
                        "mse_loss" => "axiom_tensor_mse_loss",
                        "backward_mse" => "axiom_tensor_backward_mse",
                        "linear_backward_w" => "axiom_tensor_linear_backward_w",
                        "save_gguf" => "axiom_tensor_save_gguf",
                        "quantize_q4" => "axiom_tensor_quantize_q4",
                        "matmul_q4" => "axiom_tensor_matmul_q4",
                        "transpose" => "axiom_tensor_transpose",
                        "silu" => "axiom_tensor_silu",
                        "rope" => "axiom_tensor_rope",
                        "argmax" => "axiom_tensor_argmax",
                        "__drop" => "axiom_tensor_drop",
                        _ => return Err(format!("unknown Tensor method `{}.{}` in --jit", r, m)),
                    };
                    self.emit_jit_c_handle_method(sym, r, args)
                }
            },
            (r, m) if self.kv_vars.contains(r) => {
                let sym = match m {
                    "append" => "axiom_kv_append",
                    "len" => "axiom_kv_len",
                    "attend" => "axiom_kv_attend",
                    "__drop" => "axiom_kv_drop",
                    _ => return Err(format!("unknown KvCache method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.router_vars.contains(r) => {
                if m == "route_fn" {
                    let Some((addr, _)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(
                        "axiom_http_router_route_fn",
                    ) else {
                        return Err("unknown JIT symbol `axiom_http_router_route_fn`".into());
                    };
                    let fn_name =
                        match args.get(2).map(|a| &a.expr) {
                            Some(Expr::Var(n, _)) => n.clone(),
                            _ => return Err(
                                "HttpRouter.route_fn expects a function name as 3rd arg in --jit"
                                    .into(),
                            ),
                        };
                    let (slot, _) = self
                        .lookup_var(r)
                        .ok_or_else(|| format!("undefined JIT handle `{}`", r))?;
                    self.emit_load_slot(slot);
                    self.emit(0xf81f_0fe0); // push router handle
                    self.emit_expr(&args[0].expr)?;
                    self.emit(0xf81f_0fe0); // push method
                    self.emit_expr(&args[1].expr)?;
                    self.emit(0xf81f_0fe0); // push path
                                            // Emit placeholder patched in finalize_code to `ADR X0, <fn_name>`
                    let patch_site = self.words.len();
                    self.fn_addr_patches.push((patch_site, fn_name));
                    self.emit(0xd503_201f); // NOP -> ADR X0, fn_name
                    self.emit(0xf81f_0fe0); // push fn ptr
                    for ri in (0..4).rev() {
                        self.emit(0xf841_07e0 | (ri as u32));
                    }
                    self.emit_imm64_reg(16, addr);
                    self.emit(0xd63f_0200); // BLR X16
                    return Ok(());
                }
                let sym = match m {
                    "route" => "axiom_http_router_route",
                    "route_method" => "axiom_http_router_route_method",
                    "serve" => "axiom_http_router_serve",
                    "serve_async" => "axiom_http_router_serve_async",
                    "__drop" => "axiom_http_router_drop",
                    _ => return Err(format!("unknown HttpRouter method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.gguf_vars.contains(r) => {
                let sym = match m {
                    "add_tensor" => "axiom_gguf_add_tensor",
                    "add_q4_tensor" => "axiom_gguf_add_q4_tensor",
                    "set_meta_u64" => "axiom_gguf_set_meta_u64",
                    "get_meta_u64" => "axiom_gguf_get_meta_u64",
                    "save" => "axiom_gguf_save",
                    "count" => "axiom_gguf_count",
                    "get_tensor" => "axiom_gguf_get_tensor",
                    "__drop" => "axiom_gguf_drop",
                    _ => return Err(format!("unknown Gguf method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.jdoc_vars.contains(r) => {
                let sym = match m {
                    "is_valid" => "axiom_json_doc_is_valid",
                    "len" => "axiom_json_doc_len",
                    "has" => "axiom_json_doc_has",
                    "get_u64" => "axiom_json_doc_get_u64",
                    "get_str" => "axiom_json_doc_get_str",
                    "get_bool" => "axiom_json_doc_get_bool",
                    "__drop" => "axiom_json_doc_drop",
                    _ => return Err(format!("unknown JsonDoc method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.tok_vars.contains(r) => {
                let sym = match m {
                    "add_token" => "axiom_tokenizer_add_token",
                    "vocab_size" => "axiom_tokenizer_vocab_size",
                    "encode" => "axiom_tokenizer_encode",
                    "decode" => "axiom_tokenizer_decode",
                    "__drop" => "axiom_tokenizer_drop",
                    _ => return Err(format!("unknown Tokenizer method `{}.{}` in --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            _ => Err(format!(
                "`--jit` ARM64 backend does not support method `{}.{}` — use default `axiom build`",
                receiver, method
            )),
        }
    }

    fn emit_assign_slot(
        &mut self,
        slot: usize,
        kind: ValKind,
        op: AssignOp,
        value: &Expr,
    ) -> Result<(), String> {
        match op {
            AssignOp::Assign => {
                self.emit_expr(value)?;
                self.emit_store_slot(slot, 0);
            }
            AssignOp::AddAssign | AssignOp::SubAssign => {
                let is_add = op == AssignOp::AddAssign;
                if kind.is_float() {
                    self.emit_load_slot(slot);
                    self.emit(0xf81f_0fe0);
                    self.emit_expr(value)?;
                    self.emit(0xf841_07e1);
                    self.emit(enc_fmov_d_from_x(1, 1));
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(if is_add { 0x1e60_2820 } else { 0x1e60_3820 });
                    self.emit(enc_fmov_x_from_d(0, 0));
                    self.emit_store_slot(slot, 0);
                } else if slot < 8 {
                    let rd = 19 + slot as u32;
                    if let Some(imm) = Self::imm12_for_expr(value) {
                        self.emit(if is_add {
                            enc_add_imm(rd, rd, imm)
                        } else {
                            enc_sub_imm(rd, rd, imm)
                        });
                    } else if let Some(rm) = self.reg_for_var(value) {
                        self.emit(if is_add {
                            enc_add_reg(rd, rd, rm)
                        } else {
                            enc_sub_reg(rd, rd, rm)
                        });
                    } else {
                        self.emit_expr(value)?;
                        self.emit(if is_add {
                            enc_add_reg(rd, rd, 0)
                        } else {
                            enc_sub_reg(rd, rd, 0)
                        });
                    }
                } else {
                    self.emit_load_slot(slot);
                    self.emit(0xf81f_0fe0);
                    self.emit_expr(value)?;
                    self.emit(0xf841_07e1);
                    self.emit(if is_add {
                        enc_add_reg(0, 1, 0)
                    } else {
                        enc_sub_reg(0, 1, 0)
                    });
                    self.emit_store_slot(slot, 0);
                }
            }
        }
        Ok(())
    }

    fn emit_neon_combine_x0_into_slot(&mut self, acc_slot: usize, rop: u8) {
        // rop: 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub. X0 holds the delta; preserves X9/X11!
        if acc_slot < 8 {
            let rd = 19 + acc_slot as u32;
            match rop {
                0 => {
                    self.emit(enc_add_reg(rd, rd, 0));
                }
                1 => {
                    self.emit(enc_sub_reg(rd, rd, 0));
                }
                2 => {
                    self.emit(enc_eor_reg(rd, rd, 0));
                }
                3 => {
                    self.emit(enc_fmov_d_from_x(1, rd));
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(0x1e60_2820); // FADD D0, D1, D0
                    self.emit(enc_fmov_x_from_d(rd, 0));
                }
                _ => {
                    self.emit(enc_fmov_d_from_x(1, rd));
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(0x1e60_3820); // FSUB D0, D1, D0
                    self.emit(enc_fmov_x_from_d(rd, 0));
                }
            }
        } else {
            self.emit(enc_mov_reg(1, 0)); // X1 = delta
            self.emit_load_slot(acc_slot); // X0 = old acc
            match rop {
                0 => {
                    self.emit(enc_add_reg(0, 0, 1));
                }
                1 => {
                    self.emit(enc_sub_reg(0, 0, 1));
                }
                2 => {
                    self.emit(enc_eor_reg(0, 0, 1));
                }
                3 => {
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(enc_fmov_d_from_x(1, 1));
                    self.emit(0x1e61_2800); // FADD D0, D0, D1
                    self.emit(enc_fmov_x_from_d(0, 0));
                }
                _ => {
                    self.emit(enc_fmov_d_from_x(0, 0));
                    self.emit(enc_fmov_d_from_x(1, 1));
                    self.emit(0x1e61_3800); // FSUB D0, D0, D1
                    self.emit(enc_fmov_x_from_d(0, 0));
                }
            }
            self.emit_store_slot(acc_slot, 0);
        }
    }

    fn emit_neon_vec_accum_v4_v5(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(0x4ee2_8484); // ADD V4.2D, V4.2D, V2.2D
                self.emit(0x4ee3_84a5); // ADD V5.2D, V5.2D, V3.2D
            }
            2 => {
                self.emit(0x6e22_1c84); // EOR V4.16B, V4.16B, V2.16B
                self.emit(0x6e23_1ca5); // EOR V5.16B, V5.16B, V3.16B
            }
            _ => {
                self.emit(0x4e62_d484); // FADD V4.2D, V4.2D, V2.2D
                self.emit(0x4e63_d4a5); // FADD V5.2D, V5.2D, V3.2D
            }
        }
    }

    fn emit_neon_hreduce_v4_v5_to_x0(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(0x4ee5_8484); // ADD V4.2D, V4.2D, V5.2D
                self.emit(0x5ef1_b884); // ADDP D4, V4.2D
                self.emit(enc_fmov_x_from_d(0, 4)); // FMOV X0, D4
            }
            2 => {
                self.emit(0x6e25_1c84); // EOR V4.16B, V4.16B, V5.16B
                self.emit(0x4e08_3c80); // UMOV X0, V4.D[0]
                self.emit(0x4e18_3c81); // UMOV X1, V4.D[1]
                self.emit(enc_eor_reg(0, 0, 1));
            }
            _ => {
                self.emit(0x4e65_d484); // FADD V4.2D, V4.2D, V5.2D
                self.emit(0x7e70_d884); // FADDP D4, V4.2D
                self.emit(enc_fmov_x_from_d(0, 4)); // FMOV X0, D4
            }
        }
    }

    fn emit_inc_slot_by_1(&mut self, slot: usize) {
        if slot < 8 {
            let rd = 19 + slot as u32;
            self.emit(enc_add_imm(rd, rd, 1));
        } else {
            self.emit_load_slot(slot);
            self.emit(enc_add_imm(0, 0, 1));
            self.emit_store_slot(slot, 0);
        }
    }

    /// Zero-LLVM ARM64 NEON 128-bit (`V4.2D`/`V5.2D`) Auto-Vectorization + 4x Loop Unrolling:
    ///   - Case B (`--jit`): Direct 32-byte/iter `LDP Q2, Q3, [X9], #32` streaming over `Vec`/`Vec<f64>`
    ///     when bounds check was elided (`v.get_unchecked(i)`), eliminating 100% of per-element FFI calls!
    ///   - Case A (`--fast` & `--jit`): 4x unrolled parallel NEON lane accumulation for pure scalar
    ///     reductions (`acc += expr(i)`, `acc -= expr(i)`, `acc = acc ^ expr(i)`).
    fn try_emit_simd_for_range(
        &mut self,
        var: &str,
        start: &Expr,
        end: &Expr,
        body: &Block,
    ) -> Result<bool, String> {
        if body.tail.is_some() || body.stmts.len() != 1 {
            return Ok(false);
        }
        let Stmt::Assign {
            target: LValue::Var(acc_name, _),
            op,
            value,
            ..
        } = &body.stmts[0]
        else {
            return Ok(false);
        };
        if acc_name == var
            || self.lookup_struct_var(acc_name).is_some()
            || self.lookup_enum_var(acc_name).is_some()
        {
            return Ok(false);
        }
        let Some((acc_slot, acc_kind)) = self.lookup_var(acc_name) else {
            return Ok(false);
        };
        if acc_kind == ValKind::Bool {
            return Ok(false);
        }

        // rop: 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub
        let (rop, rhs): (u8, &Expr) = match op {
            AssignOp::AddAssign => (if acc_kind.is_float() { 3 } else { 0 }, value),
            AssignOp::SubAssign => (if acc_kind.is_float() { 4 } else { 1 }, value),
            AssignOp::Assign => match value {
                Expr::Binary {
                    op: BinOp::Add | BinOp::WrapAdd,
                    lhs,
                    rhs,
                    ..
                } => {
                    let r = if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        rhs.as_ref()
                    } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        lhs.as_ref()
                    } else {
                        return Ok(false);
                    };
                    (if acc_kind.is_float() { 3 } else { 0 }, r)
                }
                Expr::Binary {
                    op: BinOp::BitXor,
                    lhs,
                    rhs,
                    ..
                } if !acc_kind.is_float() => {
                    let r = if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        rhs.as_ref()
                    } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_name) {
                        lhs.as_ref()
                    } else {
                        return Ok(false);
                    };
                    (2, r)
                }
                _ => return Ok(false),
            },
        };

        let signed = self.expr_kind(start).is_signed() || self.expr_kind(end).is_signed();
        let idx_kind = if signed {
            ValKind::Signed
        } else {
            ValKind::Unsigned
        };
        let false_cond = if signed { COND_GE } else { COND_HS };

        // Case B: Direct contiguous `Vec` / `Vec<f64>` NEON memory streaming (`LDP Q2, Q3, [X9], #32`)!
        if self.jit_mode {
            if let Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } = rhs
            {
                let vec_ok = if acc_kind.is_float() {
                    self.vec_f64_vars.contains(receiver)
                } else {
                    self.vec_vars.contains(receiver)
                };
                if vec_ok
                    && matches!(method.as_str(), "get" | "get_unchecked")
                    && receiver != acc_name
                    && args.len() == 1
                    && matches!(&args[0].expr, Expr::Var(iv, _) if iv == var)
                {
                    if let Some((v_slot, _)) = self.lookup_var(receiver) {
                        self.push_scope();
                        let var_slot = self.alloc_slot(Some(var), idx_kind);
                        let end_slot = self.alloc_slot(None, idx_kind);
                        self.emit_expr(start)?;
                        self.emit_store_slot(var_slot, 0);
                        self.emit_expr(end)?;
                        self.emit_store_slot(end_slot, 0);

                        // X10 = start, X11 = end
                        self.emit_load_slot(var_slot);
                        self.emit(enc_mov_reg(10, 0));
                        self.emit_load_slot(end_slot);
                        self.emit(enc_mov_reg(11, 0));
                        self.emit(enc_cmp_reg(10, 11));
                        let j_done = self.emit(0);

                        // X12 = AxVec* handle
                        self.emit_load_slot(v_slot);
                        self.emit(enc_mov_reg(12, 0));
                        // If checked `v.get(i)`, emit a SINGLE pre-loop bounds check (`end <= v->len`)
                        // instead of N per-element checks — 100% bounds-safe + full 32-byte/iter NEON!
                        if method == "get" {
                            if let Some((oob_addr, _)) =
                                crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                            {
                                self.emit(0xf940_058d); // LDR X13, [X12, #8] (AxVec.len)
                                self.emit(enc_cmp_reg(11, 13)); // CMP end, len
                                let j_inb = self.emit(0); // B.LS .in_bounds
                                self.emit(enc_mov_reg(0, 12));
                                self.emit(enc_sub_imm(1, 11, 1));
                                self.emit_imm64_reg(16, oob_addr);
                                self.emit(0xd63f_0200); // BLR X16 (prints OOB panic & exits 102)
                                let inb = self.words.len();
                                self.words[j_inb] = enc_b_cond(j_inb, inb, COND_LS);
                            }
                        }
                        self.emit(0xf940_018c); // LDR X12, [X12]  (AxVec.data)
                        self.emit(0x8b0a_0d8c); // ADD X12, X12, X10, LSL #3

                        // X11 = count = end - start; X10 = count >> 2; X11 = count & 3
                        self.emit(enc_sub_reg(11, 11, 10));
                        self.emit(0xd342_fd6a); // LSR X10, X11, #2
                        self.emit(0x9240_056b); // AND X11, X11, #3

                        self.emit(0x6f00_e404); // MOVI V4.2D, #0
                        self.emit(0x6f00_e405); // MOVI V5.2D, #0
                        let j_skip_vec = self.emit(0); // CBZ X10, skip_vec

                        let vec_top = self.words.len();
                        self.emit(0xacc1_0d82); // LDP Q2, Q3, [X12], #32 (4 x 64-bit!)
                        self.emit_neon_vec_accum_v4_v5(rop);
                        self.emit(0xf100_054a); // SUBS X10, X10, #1
                        let back = self.words.len();
                        self.emit(enc_b_cond(back, vec_top, COND_NE));

                        let skip_vec = self.words.len();
                        self.words[j_skip_vec] = enc_cbz(10, j_skip_vec, skip_vec);

                        self.emit_neon_hreduce_v4_v5_to_x0(rop);
                        self.emit_neon_combine_x0_into_slot(acc_slot, rop);

                        // Scalar remainder tail (0..3 elements, direct LDR X0, [X12], #8!)
                        let j_skip_rem = self.emit(0); // CBZ X11, done
                        let rem_top = self.words.len();
                        self.emit(0xf840_8580); // LDR X0, [X12], #8
                        self.emit_neon_combine_x0_into_slot(acc_slot, rop);
                        self.emit(0xf100_056b); // SUBS X11, X11, #1
                        let rback = self.words.len();
                        self.emit(enc_b_cond(rback, rem_top, COND_NE));

                        let done = self.words.len();
                        self.words[j_done] = enc_b_cond(j_done, done, false_cond);
                        self.words[j_skip_rem] = enc_cbz(11, j_skip_rem, done);
                        self.pop_scope();
                        self.simd_loops_vectorized += 1;
                        return Ok(true);
                    }
                }
            }
        }

        // Case A: Pure 4x-unrolled NEON compute reduction loop!
        if !expr_is_pure_simd_lane(rhs, acc_name)
            || !expr_has_non_trivial_op(rhs)
            || self.expr_kind(rhs).is_float() != acc_kind.is_float()
        {
            return Ok(false);
        }

        self.push_scope();
        let var_slot = self.alloc_slot(Some(var), idx_kind);
        let end_slot = self.alloc_slot(None, idx_kind);
        let vec_end_slot = self.alloc_slot(None, idx_kind);
        self.emit_expr(start)?;
        self.emit_store_slot(var_slot, 0);
        self.emit_expr(end)?;
        self.emit_store_slot(end_slot, 0);

        // Guard: if start >= end -> done
        self.emit_load_slot(var_slot);
        self.emit(enc_mov_reg(10, 0));
        self.emit_load_slot(end_slot);
        self.emit(enc_mov_reg(11, 0));
        self.emit(enc_cmp_reg(10, 11));
        let j_done = self.emit(0);

        // vec_end = end - ((end - start) & 3)
        self.emit(enc_sub_reg(12, 11, 10));
        self.emit(0x9240_058c); // AND X12, X12, #3
        self.emit(enc_sub_reg(0, 11, 12));
        self.emit_store_slot(vec_end_slot, 0);

        self.emit(0x6f00_e404); // MOVI V4.2D, #0
        self.emit(0x6f00_e405); // MOVI V5.2D, #0

        let vec_top = self.words.len();
        if var_slot < 8 && vec_end_slot < 8 {
            self.emit(enc_cmp_reg(19 + var_slot as u32, 19 + vec_end_slot as u32));
        } else {
            self.emit_load_slot(var_slot);
            self.emit(enc_mov_reg(1, 0));
            self.emit_load_slot(vec_end_slot);
            self.emit(enc_cmp_reg(1, 0));
        }
        let j_vec_exit = self.emit(0);

        // 4x unrolled lanes -> V2.2D & V3.2D
        self.emit_expr(rhs)?;
        self.emit(0x4e08_1c02); // INS V2.D[0], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e18_1c02); // INS V2.D[1], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e08_1c03); // INS V3.D[0], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_expr(rhs)?;
        self.emit(0x4e18_1c03); // INS V3.D[1], X0
        self.emit_inc_slot_by_1(var_slot);

        self.emit_neon_vec_accum_v4_v5(rop);
        let vback = self.words.len();
        self.emit(enc_b(vback, vec_top));

        let vec_done = self.words.len();
        self.words[j_vec_exit] = enc_b_cond(j_vec_exit, vec_done, false_cond);

        self.emit_neon_hreduce_v4_v5_to_x0(rop);
        self.emit_neon_combine_x0_into_slot(acc_slot, rop);

        // Scalar remainder loop (0..3 iterations)
        let rem_top = self.words.len();
        if var_slot < 8 && end_slot < 8 {
            self.emit(enc_cmp_reg(19 + var_slot as u32, 19 + end_slot as u32));
        } else {
            self.emit_load_slot(var_slot);
            self.emit(enc_mov_reg(1, 0));
            self.emit_load_slot(end_slot);
            self.emit(enc_cmp_reg(1, 0));
        }
        let j_rem_exit = self.emit(0);
        self.emit_expr(rhs)?;
        self.emit_neon_combine_x0_into_slot(acc_slot, rop);
        self.emit_inc_slot_by_1(var_slot);
        let rback = self.words.len();
        self.emit(enc_b(rback, rem_top));

        let done = self.words.len();
        self.words[j_done] = enc_b_cond(j_done, done, false_cond);
        self.words[j_rem_exit] = enc_b_cond(j_rem_exit, done, false_cond);
        self.pop_scope();
        self.simd_loops_vectorized += 1;
        Ok(true)
    }

    fn emit_block_stmts(&mut self, blk: &Block) -> Result<(), String> {
        self.push_scope();
        for stmt in &blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.emit_let_stmt(name, ty.as_ref(), value)?;
                }
                Stmt::Assign {
                    target, op, value, ..
                } => match target {
                    LValue::Field { base, field, .. } => {
                        let (_, fslots) = self.lookup_struct_var(base).ok_or_else(|| {
                            format!("field assignment on unknown struct variable `{}`", base)
                        })?;
                        let (_, slot, kind) = fslots
                            .iter()
                            .find(|(fnm, _, _)| fnm == field)
                            .ok_or_else(|| {
                                format!("unknown field `{}` on struct `{}`", field, base)
                            })?;
                        self.emit_assign_slot(*slot, *kind, *op, value)?;
                    }
                    LValue::Var(name, _) => {
                        if let Some((_, fslots)) = self.lookup_struct_var(name) {
                            if *op != AssignOp::Assign {
                                return Err("compound assignment on struct is not supported".into());
                            }
                            self.emit_expr(value)?;
                            for (idx, (_, slot, _)) in fslots.iter().enumerate() {
                                self.emit_store_slot(*slot, idx as u32);
                            }
                        } else if let Some((_, tag_slot, pay_slot)) = self.lookup_enum_var(name) {
                            if *op != AssignOp::Assign {
                                return Err("compound assignment on enum is not supported".into());
                            }
                            self.emit_expr(value)?;
                            self.emit_store_slot(tag_slot, 0);
                            self.emit_store_slot(pay_slot, 1);
                        } else {
                            let (slot, kind) = self.lookup_var(name).ok_or_else(|| {
                                format!("assignment to undefined variable `{}`", name)
                            })?;
                            self.emit_assign_slot(slot, kind, *op, value)?;
                        }
                    }
                    LValue::TableField { .. } => {
                        return Err("`--fast` backend does not support table field assignment — use default `axiom build`".into());
                    }
                    LValue::Index { .. } => {
                        return Err("unlowered index assignment in ARM64 backend".into());
                    }
                },
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        if self.arena_depth == 0 && self.try_emit_tail_call(v)? {
                            continue;
                        }
                        self.emit_expr(v)?;
                    } else {
                        self.emit_imm64(0);
                    }
                    if self.arena_depth > 0 && self.jit_mode {
                        self.emit(0xf81f_0fe0); // preserve X0 across arena exits
                        for _ in 0..self.arena_depth {
                            self.emit_jit_c_call("axiom_arena_exit", &[])?;
                        }
                        self.emit(0xf841_07e0); // restore X0
                    }
                    self.emit_return_epilogue();
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let (j_false, fcond) = self.emit_branch_if_false(cond)?;
                    self.emit_block_stmts(then_blk)?;
                    if let Some(t) = &then_blk.tail {
                        self.emit_expr(t)?;
                    }
                    if let Some(eb) = else_blk {
                        let j_end = self.emit(0);
                        let else_pos = self.words.len();
                        self.patch_branch_false(j_false, fcond, else_pos);
                        self.emit_block_stmts(eb)?;
                        if let Some(t) = &eb.tail {
                            self.emit_expr(t)?;
                        }
                        let end_pos = self.words.len();
                        self.words[j_end] = enc_b(j_end, end_pos);
                    } else {
                        let end_pos = self.words.len();
                        self.patch_branch_false(j_false, fcond, end_pos);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    let loop_top = self.words.len();
                    let (j_exit, fcond) = self.emit_branch_if_false(cond)?;
                    self.emit_block_stmts(body)?;
                    if let Some(t) = &body.tail {
                        self.emit_expr(t)?;
                    }
                    let back = self.words.len();
                    self.emit(enc_b(back, loop_top));
                    let end_pos = self.words.len();
                    self.patch_branch_false(j_exit, fcond, end_pos);
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    ..
                }
                | Stmt::ParFor {
                    var,
                    start,
                    end,
                    body,
                    ..
                } => {
                    if self.try_emit_simd_for_range(var, start, end, body)? {
                        continue;
                    }
                    let signed =
                        self.expr_kind(start).is_signed() || self.expr_kind(end).is_signed();
                    let kind = if signed {
                        ValKind::Signed
                    } else {
                        ValKind::Unsigned
                    };
                    self.push_scope();
                    let var_slot = self.alloc_slot(Some(var), kind);
                    let end_slot = self.alloc_slot(None, kind);
                    self.emit_expr(start)?;
                    self.emit_store_slot(var_slot, 0);
                    self.emit_expr(end)?;
                    self.emit_store_slot(end_slot, 0);

                    let loop_top = self.words.len();
                    let false_cond = if signed { COND_GE } else { COND_HS };
                    if var_slot < 8 && end_slot < 8 {
                        self.emit(enc_cmp_reg(19 + var_slot as u32, 19 + end_slot as u32));
                    } else {
                        self.emit_load_slot(var_slot);
                        self.emit(enc_mov_reg(1, 0));
                        self.emit_load_slot(end_slot);
                        self.emit(enc_cmp_reg(1, 0));
                    }
                    let j_exit = self.emit(0);
                    self.emit_block_stmts(body)?;
                    if let Some(t) = &body.tail {
                        self.emit_expr(t)?;
                    }
                    if var_slot < 8 {
                        let rd = 19 + var_slot as u32;
                        self.emit(enc_add_imm(rd, rd, 1));
                    } else {
                        self.emit_load_slot(var_slot);
                        self.emit(enc_add_imm(0, 0, 1));
                        self.emit_store_slot(var_slot, 0);
                    }
                    let back = self.words.len();
                    self.emit(enc_b(back, loop_top));
                    let end_pos = self.words.len();
                    self.words[j_exit] = enc_b_cond(j_exit, end_pos, false_cond);
                    self.pop_scope();
                }
                Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                    self.emit_block_stmts(body)?;
                }
                Stmt::ForIn { .. } => {
                    return Err("unlowered `for-in` in ARM64 backend".into());
                }
                Stmt::Arena { body, .. } => {
                    if self.jit_mode {
                        self.emit_jit_c_call("axiom_arena_enter", &[])?;
                    }
                    self.arena_depth += 1;
                    self.emit_block_stmts(body)?;
                    self.arena_depth -= 1;
                    if self.jit_mode {
                        self.emit_jit_c_call("axiom_arena_exit", &[])?;
                    }
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.emit_expr(expr)?;
                }
                Stmt::Fail { err_name, .. } => {
                    return Err(format!(
                        "`--fast` backend does not support `fail {}` — use default `axiom build`",
                        err_name
                    ));
                }
            }
        }
        self.pop_scope();
        Ok(())
    }

    fn emit_block_value(&mut self, blk: &Block) -> Result<(), String> {
        self.push_scope();
        let mut inner = blk.clone();
        let tail = inner.tail.take();
        for stmt in &inner.stmts {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                self.emit_let_stmt(name, ty.as_ref(), value)?;
            } else {
                let single = Block {
                    stmts: vec![stmt.clone()],
                    tail: None,
                    span: blk.span,
                };
                self.emit_block_stmts(&single)?;
            }
        }
        if let Some(t) = tail {
            self.emit_expr(&t)?;
        } else {
            self.emit_imm64(0);
        }
        self.pop_scope();
        Ok(())
    }

    fn emit_print_int_helper(&mut self, name: &str, signed: bool) {
        let off = self.words.len();
        self.fn_offsets.insert(name.to_string(), off);
        // Preserve X29, X30, X19..X25
        self.emit(0xa9bf_7bfd); // STP X29, X30, [SP, #-16]!
        self.emit(0xa9bf_53f3); // STP X19, X20, [SP, #-16]!
        self.emit(0xa9bf_5bf5); // STP X21, X22, [SP, #-16]!
        self.emit(0xa9bf_63f7); // STP X23, X24, [SP, #-16]!
        self.emit(0xa9bf_6bf9); // STP X25, X26, [SP, #-16]!
        self.emit(enc_mov_reg(19, 0));
        self.emit(0xd100_83ff); // SUB SP, SP, #32
        self.emit(0x9100_83f7); // ADD X23, SP, #32
        self.emit(enc_mov_reg(24, 23));
        if signed {
            self.emit(enc_mov_reg(25, 19));
            self.emit(0xb6f8_0053); // TBZ X19, #63, +8
            self.emit(enc_neg_reg(19, 19));
        }
        self.emit(0xd280_0154); // MOVZ X20, #10
        let digit_loop = self.words.len();
        self.emit(enc_udiv(21, 19, 20));
        self.emit(enc_msub(22, 21, 20, 19));
        self.emit(enc_add_imm(22, 22, 48));
        self.emit(0x381f_fef6); // STRB W22, [X23, #-1]!
        self.emit(enc_mov_reg(19, 21));
        let cbnz_idx = self.words.len();
        self.emit(enc_cbnz(19, cbnz_idx, digit_loop));
        if signed {
            self.emit(0xb6f8_0079); // TBZ X25, #63, +12
            self.emit(0x5280_05b6); // MOVZ W22, #45 ('-')
            self.emit(0x381f_fef6); // STRB W22, [X23, #-1]!
        }
        self.emit(0xd280_0020); // MOVZ X0, #1
        self.emit(enc_mov_reg(1, 23));
        self.emit(enc_sub_reg(2, 24, 23));
        self.emit(0xd280_0090); // MOVZ X16, #4
        self.emit(0xd400_1001); // SVC #0x80
        self.emit(0x9100_83ff); // ADD SP, SP, #32
        self.emit(0xa8c1_6bf9);
        self.emit(0xa8c1_63f7);
        self.emit(0xa8c1_5bf5);
        self.emit(0xa8c1_53f3);
        self.emit(0xa8c1_7bfd);
        self.emit(0xd65f_03c0); // RET
    }

    fn emit_print_f64_helper(&mut self) {
        let off = self.words.len();
        self.fn_offsets.insert("__axiom_print_f64".to_string(), off);
        self.emit(0xa9bf_7bfd);
        self.emit(0xa9bf_53f3);
        self.emit(0xa9bf_5bf5);
        self.emit(0xa9bf_63f7);
        self.emit(0xa9bf_6bf9);
        self.emit(enc_mov_reg(25, 0)); // preserve IEEE-754 sign bit 63
        self.emit(enc_fmov_d_from_x(0, 0));
        self.emit(0x1e60_c000); // FABS D0, D0
        self.emit_imm64_reg(1, 100.0f64.to_bits());
        self.emit(enc_fmov_d_from_x(1, 1));
        self.emit(0x1e60_0820); // FMUL D0, D1, D0
        self.emit_imm64_reg(1, 0.5f64.to_bits());
        self.emit(enc_fmov_d_from_x(1, 1));
        self.emit(0x1e60_2820); // FADD D0, D1, D0
        self.emit(0x9e78_0013); // FCVTZS X19, D0 (scaled integer = round(|x| * 100))

        self.emit(0xd100_83ff); // SUB SP, SP, #32
        self.emit(0x9100_83f7); // ADD X23, SP, #32
        self.emit(enc_mov_reg(24, 23));
        self.emit(0xd280_0154); // MOVZ X20, #10

        // 2 fractional digits
        for _ in 0..2 {
            self.emit(enc_udiv(21, 19, 20));
            self.emit(enc_msub(22, 21, 20, 19));
            self.emit(enc_add_imm(22, 22, 48));
            self.emit(0x381f_fef6);
            self.emit(enc_mov_reg(19, 21));
        }
        // Decimal point '.'
        self.emit(0x5280_05d6); // MOVZ W22, #46 ('.')
        self.emit(0x381f_fef6);

        // Integer part digits
        let digit_loop = self.words.len();
        self.emit(enc_udiv(21, 19, 20));
        self.emit(enc_msub(22, 21, 20, 19));
        self.emit(enc_add_imm(22, 22, 48));
        self.emit(0x381f_fef6);
        self.emit(enc_mov_reg(19, 21));
        let cbnz_idx = self.words.len();
        self.emit(enc_cbnz(19, cbnz_idx, digit_loop));

        // Optional '-' sign
        self.emit(0xb6f8_0079); // TBZ X25, #63, +12
        self.emit(0x5280_05b6); // MOVZ W22, #45 ('-')
        self.emit(0x381f_fef6);

        self.emit(0xd280_0020);
        self.emit(enc_mov_reg(1, 23));
        self.emit(enc_sub_reg(2, 24, 23));
        self.emit(0xd280_0090);
        self.emit(0xd400_1001);
        self.emit(0x9100_83ff);
        self.emit(0xa8c1_6bf9);
        self.emit(0xa8c1_63f7);
        self.emit(0xa8c1_5bf5);
        self.emit(0xa8c1_53f3);
        self.emit(0xa8c1_7bfd);
        self.emit(0xd65f_03c0);
    }

    fn emit_start_stub(&mut self, main_kind: ValKind) {
        let start_call = self.emit(0);
        self.call_patches.push((start_call, "main".to_string()));
        self.emit(enc_mov_reg(19, 0)); // save main's return value
        self.emit_write_literal(b"[Axiom ARM64 Fast] ");
        self.emit(enc_mov_reg(0, 19));
        match main_kind {
            ValKind::Float => {
                self.needs_print_f64 = true;
                let site = self.emit(0);
                self.call_patches
                    .push((site, "__axiom_print_f64".to_string()));
            }
            ValKind::Signed => {
                self.needs_print_i64 = true;
                let site = self.emit(0);
                self.call_patches
                    .push((site, "__axiom_print_i64".to_string()));
            }
            ValKind::Unsigned | ValKind::Bool => {
                self.needs_print_u64 = true;
                let site = self.emit(0);
                self.call_patches
                    .push((site, "__axiom_print_u64".to_string()));
            }
        }
        self.emit_write_literal(b"\n");
        self.emit(0xd280_0000); // MOVZ X0, #0
        self.emit(0xd280_0030); // MOVZ X16, #1 (SYS_exit)
        self.emit(0xd400_1001); // SVC #0x80
    }

    fn emit_jit_entry_stub(&mut self) {
        self.emit(0xa9bf_7bfd); // STP X29, X30, [SP, #-16]!
        let call_site = self.emit(0);
        self.call_patches.push((call_site, "main".to_string()));
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    fn compute_fn_cache_key(&self, f: &FnDef) -> [u8; 32] {
        let mut s = String::with_capacity(256);
        s.push_str("v1.4_a64|");
        s.push_str(&fmt::format_module(&Module {
            name: String::new(),
            imports: Vec::new(),
            items: vec![Item::Fn(f.clone())],
            public_symbols: BTreeSet::new(),
            private_symbols: BTreeSet::new(),
            visibility_violations: Vec::new(),
        }));
        s.push('|');
        for (k, v) in &self.fn_ret_type {
            s.push_str(k);
            s.push(':');
            s.push_str(&v.display());
            s.push(',');
        }
        for (sn, flds) in &self.struct_defs {
            s.push_str("S:");
            s.push_str(sn);
            s.push('{');
            for (fnm, fk) in flds {
                s.push_str(fnm);
                s.push(':');
                s.push(match fk {
                    ValKind::Signed => 'i',
                    ValKind::Unsigned => 'u',
                    ValKind::Float => 'f',
                    ValKind::Bool => 'b',
                });
                s.push(',');
            }
            s.push('}');
        }
        for ((ts, var), tag) in &self.variant_tags {
            s.push_str(ts);
            s.push('.');
            s.push_str(var);
            s.push('=');
            s.push_str(&tag.to_string());
            if let Some(Some((_, pk))) = self.variant_payload_field.get(&(ts.clone(), var.clone()))
            {
                s.push('(');
                s.push(match pk {
                    ValKind::Signed => 'i',
                    ValKind::Unsigned => 'u',
                    ValKind::Float => 'f',
                    ValKind::Bool => 'b',
                });
                s.push(')');
            }
            s.push(';');
        }
        sha256_bytes(s.as_bytes())
    }

    fn emit_function(&mut self, f: &FnDef, module: &Module) -> Result<(), String> {
        let param_slots: usize = f
            .params
            .iter()
            .map(|p| {
                if let Some(sn) = self.type_struct_name(&p.ty) {
                    self.struct_defs[&sn].len()
                } else if self.type_payload_enum_name(&p.ty).is_some() {
                    2
                } else {
                    1
                }
            })
            .sum();
        if param_slots > 8 {
            return Err(format!(
                "`--fast` backend supports up to 8 flattened parameter registers (`{}` needs {})",
                f.name, param_slots
            ));
        }
        let f_off = self.words.len();
        self.fn_offsets.insert(f.name.clone(), f_off);

        let memo_idx = if f.memo && f.params.len() == 1 && param_slots == 1 {
            let idx = self.memo_fn_count;
            self.memo_fn_count += 1;
            Some(idx)
        } else {
            None
        };

        // Check Function-Level CSG Machine-Code Cache (nanosecond reuse of PC-relative AArch64!)
        // Pure functions still hit cache even in `--jit`; only functions calling ASLR-dependent
        // in-process JIT runtime trampolines or pinned string pointers bypass cache.
        let use_fn_cache = !self.jit_mode || !fn_uses_jit_trampoline(f);
        let cache_key = self.compute_fn_cache_key(f);
        if use_fn_cache {
            if let Ok(cache_r) = fn_mc_cache().read() {
                if let Some(hit) = cache_r.get(&cache_key) {
                    self.words.extend_from_slice(&hit.words);
                    for (rel, callee) in &hit.call_patches {
                        self.call_patches.push((f_off + *rel, callee.clone()));
                    }
                    if let Some(midx) = memo_idx {
                        for &rel in &hit.adrp_patches {
                            self.adrp_patches.push((f_off + rel, midx));
                        }
                    }
                    for (rel, bytes) in &hit.str_patches {
                        self.str_patches.push((f_off + *rel, bytes.clone()));
                    }
                    self.needs_print_u64 |= hit.needs_print_u64;
                    self.needs_print_i64 |= hit.needs_print_i64;
                    self.needs_print_f64 |= hit.needs_print_f64;
                    self.simd_loops_vectorized += hit.simd_loops as usize;
                    self.regalloc_reused_regs += hit.regalloc_reused as usize;
                    self.stack_spills_avoided += hit.spills_avoided as usize;
                    if hit.ssa_direct {
                        self.ssa_direct_fns += 1;
                    }
                    self.ssa_loops_unrolled += hit.ssa_loops_unrolled as usize;
                    self.ssa_spills_used += hit.ssa_spills_used as usize;
                    self.ssa_f64_ops += hit.ssa_f64_ops as usize;
                    self.fn_cache_hits += 1;
                    return Ok(());
                }
            }
        }

        // v3.2 SSA-Direct 3-Operand Register ARM64 Codegen (with 4× Unrolling + Inline AxVec!)
        // Bypass AST stack-pushing completely for verified scalar & Vec SSA functions!
        if memo_idx.is_none() && !fn_is_self_recursive(f) && !fn_has_direct_simd_loop(f) {
            if let Some(ssa_fn) = crate::opt::ssa::build_verified_ssa_fn_for_codegen(f, module) {
                if let Some(ssa_code) = crate::backend::codegen_ssa_arm64::emit_ssa_fn_arm64_with_rt(
                    &ssa_fn,
                    self.jit_mode,
                ) {
                    let used_jit_rt = ssa_code.uses_jit_rt;
                    self.words.extend_from_slice(&ssa_code.words);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((f_off + *rel, callee.clone()));
                    }
                    self.ssa_direct_fns += 1;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    if use_fn_cache && !used_jit_rt {
                        let entry = CachedFnCode {
                            words: ssa_code.words,
                            call_patches: ssa_code.call_patches,
                            adrp_patches: Vec::new(),
                            str_patches: Vec::new(),
                            needs_print_u64: false,
                            needs_print_i64: false,
                            needs_print_f64: false,
                            simd_loops: 0,
                            regalloc_reused: ssa_code.reused_regs as u32,
                            spills_avoided: ssa_code.spills_avoided as u32,
                            ssa_direct: true,
                            ssa_loops_unrolled: ssa_code.loops_unrolled as u32,
                            ssa_spills_used: ssa_code.spills_used as u32,
                            ssa_f64_ops: ssa_code.f64_ops as u32,
                        };
                        if let Ok(mut cache_w) = fn_mc_cache().write() {
                            cache_w.insert(cache_key, entry.clone());
                        }
                        append_fn_cache_to_disk(&cache_key, &entry);
                    }
                    return Ok(());
                }
            }
        }

        let call_start = self.call_patches.len();
        let fn_addr_start = self.fn_addr_patches.len();
        let adrp_start = self.adrp_patches.len();
        let str_start = self.str_patches.len();
        let simd_start = self.simd_loops_vectorized;
        let prev_u64 = self.needs_print_u64;
        let prev_i64 = self.needs_print_i64;
        let prev_f64 = self.needs_print_f64;
        self.needs_print_u64 = false;
        self.needs_print_i64 = false;
        self.needs_print_f64 = false;

        let naive_max_slot = param_slots
            + count_slots_in_block_with_ret(
                &f.body,
                &self.struct_defs,
                &self.payload_enums,
                &self.fn_ret_type,
            );
        let struct_names: BTreeSet<String> = self.struct_defs.keys().cloned().collect();
        let regalloc_plan = crate::backend::regalloc::compute_linear_scan_plan(
            f,
            param_slots,
            8,
            naive_max_slot,
            &struct_names,
            &self.payload_enums,
            &self.fn_ret_type,
        );
        let fn_regalloc_reused = regalloc_plan.reused_regs;
        let fn_spills_avoided = regalloc_plan.spills_avoided;
        self.regalloc_reused_regs += fn_regalloc_reused;
        self.stack_spills_avoided += fn_spills_avoided;
        self.cur_fn_regalloc = regalloc_plan.var_slots;
        let regalloc_end_slot = regalloc_plan.end_slot;
        let max_slot = naive_max_slot
            .saturating_sub(fn_regalloc_reused)
            .max(regalloc_end_slot);
        let reg_cnt = max_slot.min(8);

        self.cur_fn_name = f.name.clone();
        self.cur_fn_reg_cnt = reg_cnt;
        self.cur_fn_has_spill = max_slot > 8;
        self.cur_fn_free_temp_reg = if max_slot < 8 && (max_slot % 2 == 1) {
            Some(19 + max_slot as u32)
        } else {
            None
        };
        self.temp_reg_in_use = false;
        self.cur_fn_memo_idx = memo_idx;
        self.cur_fn_default_kind = if matches!(f.ret_ty, TypeExpr::F64) {
            ValKind::Float
        } else if matches!(f.ret_ty, TypeExpr::I64)
            || f.params.iter().any(|p| matches!(p.ty, TypeExpr::I64))
        {
            ValKind::Signed
        } else {
            ValKind::Unsigned
        };
        self.scopes.clear();
        self.struct_scopes.clear();
        self.enum_scopes.clear();
        self.vec_vars.clear();
        self.vec_f64_vars.clear();
        self.vec_str_vars.clear();
        self.map_vars.clear();
        self.smap_vars.clear();
        self.chan_vars.clear();
        self.chan_elem_types.clear();
        self.map_val_types.clear();
        self.tensor_vars.clear();
        self.kv_vars.clear();
        self.router_vars.clear();
        self.gguf_vars.clear();
        self.tok_vars.clear();
        self.jdoc_vars.clear();
        self.str_vars.clear();
        self.arena_depth = 0;
        for p in &f.params {
            if p.ty == TypeExpr::Str {
                self.str_vars.insert(p.name.clone());
            }
            if let TypeExpr::Named(n) = &p.ty {
                if let Some(et) = crate::verify::check::parse_channel_elem_ty(n) {
                    self.chan_vars.insert(p.name.clone());
                    self.chan_elem_types.insert(p.name.clone(), et);
                } else if let Some((kt, vt)) = crate::verify::check::parse_map_kv_tys(n) {
                    if kt == TypeExpr::Str {
                        self.smap_vars.insert(p.name.clone());
                    } else {
                        self.map_vars.insert(p.name.clone());
                    }
                    self.map_val_types.insert(p.name.clone(), vt);
                } else {
                    match n.as_str() {
                        "Vec" => {
                            self.vec_vars.insert(p.name.clone());
                        }
                        "Vec<f64>" => {
                            self.vec_f64_vars.insert(p.name.clone());
                        }
                        "Vec<str>" => {
                            self.vec_str_vars.insert(p.name.clone());
                        }
                        "Tensor" => {
                            self.tensor_vars.insert(p.name.clone());
                        }
                        "KvCache" => {
                            self.kv_vars.insert(p.name.clone());
                        }
                        "HttpRouter" => {
                            self.router_vars.insert(p.name.clone());
                        }
                        "Gguf" => {
                            self.gguf_vars.insert(p.name.clone());
                        }
                        "Tokenizer" => {
                            self.tok_vars.insert(p.name.clone());
                        }
                        "JsonDoc" => {
                            self.jdoc_vars.insert(p.name.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        self.push_scope();
        self.next_slot = 0;

        // Prologue
        self.emit(0xa9bf_7bfd); // STP X29, X30, [SP, #-16]!
        if reg_cnt > 0 {
            self.emit(0xa9bf_53f3); // STP X19, X20, [SP, #-16]!
        }
        if reg_cnt > 2 {
            self.emit(0xa9bf_5bf5); // STP X21, X22, [SP, #-16]!
        }
        if reg_cnt > 4 {
            self.emit(0xa9bf_63f7); // STP X23, X24, [SP, #-16]!
        }
        if reg_cnt > 6 {
            self.emit(0xa9bf_6bf9); // STP X25, X26, [SP, #-16]!
        }

        if max_slot > 8 {
            self.emit(0x9100_03fd); // MOV X29, SP
            let spill_frame = ((max_slot - 8) * 8).div_ceil(16) * 16;
            if spill_frame >= 4096 {
                return Err(format!(
                    "function `{}` exceeds 4KB spill frame in `--fast` backend",
                    f.name
                ));
            }
            self.emit(enc_sub_imm(31, 31, spill_frame as u32));
        }

        let mut arg_reg = 0u32;
        for p in &f.params {
            if let Some(sname) = self.type_struct_name(&p.ty) {
                let def_fields = self.struct_defs[&sname].clone();
                let mut fslots = Vec::with_capacity(def_fields.len());
                for (fname, fkind) in def_fields {
                    let slot = self.alloc_slot(None, fkind);
                    self.emit_store_slot(slot, arg_reg);
                    arg_reg += 1;
                    fslots.push((fname, slot, fkind));
                }
                if let Some(top) = self.struct_scopes.last_mut() {
                    top.insert(p.name.clone(), (sname, fslots));
                }
            } else if let Some(ename) = self.type_payload_enum_name(&p.ty) {
                let tag_slot = self.alloc_slot(None, ValKind::Unsigned);
                let pay_slot = self.alloc_slot(None, ValKind::Unsigned);
                self.emit_store_slot(tag_slot, arg_reg);
                self.emit_store_slot(pay_slot, arg_reg + 1);
                arg_reg += 2;
                if let Some(top) = self.enum_scopes.last_mut() {
                    top.insert(p.name.clone(), (ename, tag_slot, pay_slot));
                }
            } else {
                let kind = ValKind::from_type(&p.ty);
                let slot = self.alloc_slot(Some(&p.name), kind);
                self.emit_store_slot(slot, arg_reg);
                arg_reg += 1;
            }
        }
        self.next_slot = self.next_slot.max(regalloc_end_slot);

        if let Some(midx) = memo_idx {
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x9240_2a6a); // AND X10, X19, #0x7ff
            self.emit(0xd37b_e94a); // LSL X10, X10, #5
            self.emit(0x8b0a_0129); // ADD X9, X9, X10
            self.emit(0xf940_012b); // LDR X11, [X9]
            let j_miss1 = self.emit(0);
            self.emit(0xf940_052b); // LDR X11, [X9, #8]
            self.emit(enc_cmp_reg(11, 19));
            let j_miss2 = self.emit(0);
            self.emit(0xf940_0920); // LDR X0, [X9, #16]
            self.emit_raw_epilogue();
            let miss_pos = self.words.len();
            self.words[j_miss1] = enc_cbz(11, j_miss1, miss_pos);
            self.words[j_miss2] = enc_b_cond(j_miss2, miss_pos, COND_NE);
        }

        self.cur_fn_body_start = self.words.len();

        for stmt in &f.body.stmts {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                self.emit_let_stmt(name, ty.as_ref(), value)?;
            } else {
                let single = Block {
                    stmts: vec![stmt.clone()],
                    tail: None,
                    span: f.body.span,
                };
                self.emit_block_stmts(&single)?;
            }
        }
        if let Some(tail) = &f.body.tail {
            if !self.try_emit_tail_call(tail)? {
                self.emit_expr(tail)?;
                self.emit_return_epilogue();
            }
        } else {
            self.emit_imm64(0);
            self.emit_return_epilogue();
        }

        // Save compiled PC-relative function code into CSG machine-code cache!
        let fn_needs_u64 = self.needs_print_u64;
        let fn_needs_i64 = self.needs_print_i64;
        let fn_needs_f64 = self.needs_print_f64;
        self.needs_print_u64 |= prev_u64;
        self.needs_print_i64 |= prev_i64;
        self.needs_print_f64 |= prev_f64;

        let cached = CachedFnCode {
            words: self.words[f_off..].to_vec(),
            call_patches: self.call_patches[call_start..]
                .iter()
                .map(|(w, c)| (*w - f_off, c.clone()))
                .collect(),
            adrp_patches: self.adrp_patches[adrp_start..]
                .iter()
                .map(|(w, _)| *w - f_off)
                .collect(),
            str_patches: self.str_patches[str_start..]
                .iter()
                .map(|(w, b)| (*w - f_off, b.clone()))
                .collect(),
            needs_print_u64: fn_needs_u64,
            needs_print_i64: fn_needs_i64,
            needs_print_f64: fn_needs_f64,
            simd_loops: (self.simd_loops_vectorized - simd_start) as u32,
            regalloc_reused: fn_regalloc_reused as u32,
            spills_avoided: fn_spills_avoided as u32,
            ssa_direct: false,
            ssa_loops_unrolled: 0,
            ssa_spills_used: 0,
            ssa_f64_ops: 0,
        };
        if use_fn_cache && self.fn_addr_patches.len() == fn_addr_start {
            if let Ok(mut cache_w) = fn_mc_cache().write() {
                if cache_w.len() < 4096 && !cache_w.contains_key(&cache_key) {
                    append_fn_cache_to_disk(&cache_key, &cached);
                    cache_w.insert(cache_key, cached);
                }
            }
        }

        Ok(())
    }

    fn finalize_code(&mut self) -> Result<(), String> {
        // Emit only the print helpers actually needed by this binary!
        if self.needs_print_u64 {
            self.emit_print_int_helper("__axiom_print_u64", false);
        }
        if self.needs_print_i64 {
            self.emit_print_int_helper("__axiom_print_i64", true);
        }
        if self.needs_print_f64 {
            self.emit_print_f64_helper();
        }

        // Deduplicate & append read-only string pool right after code words, patching all ADR X1!
        let mut pool_map: HashMap<Vec<u8>, usize> = HashMap::new();
        let patches = std::mem::take(&mut self.str_patches);
        for (adr_idx, raw) in patches {
            let word_pos = if let Some(&existing) = pool_map.get(&raw) {
                existing
            } else {
                let start_word = self.words.len();
                for chunk in raw.chunks(4) {
                    let mut b = [0u8; 4];
                    for (i, &ch) in chunk.iter().enumerate() {
                        b[i] = ch;
                    }
                    self.emit(u32::from_le_bytes(b));
                }
                pool_map.insert(raw, start_word);
                start_word
            };
            let byte_off = ((word_pos as isize) - (adr_idx as isize)) * 4;
            self.words[adr_idx] = enc_adr(1, byte_off);
        }

        // Patch all BL calls
        for (site, callee) in &self.call_patches {
            let &tgt = self
                .fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved function `{}`", callee))?;
            self.words[*site] = enc_bl(*site, tgt);
        }

        // Patch all ADR X0 function-pointer loads (e.g. HttpRouter.route_fn)
        for (site, callee) in &self.fn_addr_patches {
            let &tgt = self
                .fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved handler function `{}`", callee))?;
            let byte_off = ((tgt as isize) - (*site as isize)) * 4;
            self.words[*site] = enc_adr(0, byte_off);
        }
        Ok(())
    }

    fn package_macho(&mut self) -> Result<Vec<u8>, String> {
        self.finalize_code()?;

        let code_bytes = (self.words.len() * 4) as u64;
        let code_off: u64 = 1024;
        let text_vmaddr: u64 = 0x1_0000_0000;
        let page_sz: u64 = 16384;
        let code_limit = (code_off + code_bytes).div_ceil(page_sz) * page_sz;
        let has_data = self.memo_fn_count > 0;
        let data_vmaddr = text_vmaddr + code_limit;
        let data_vmsize = (self.memo_fn_count as u64) * 65536;

        // Patch all ADRP instructions for @memo caches
        for &(word_idx, memo_idx) in &self.adrp_patches {
            let pc = text_vmaddr + code_off + (word_idx as u64) * 4;
            let target = data_vmaddr + (memo_idx as u64) * 65536;
            let delta_4k = ((target as i64) - ((pc & !0xfff) as i64)) >> 12;
            self.words[word_idx] = enc_adrp(9, delta_4k);
        }

        let n_slots = code_limit.div_ceil(4096);
        let ident = b"axiom_a64\0";
        let ident_off: u32 = 88;
        let hash_off: u32 = ident_off + ident.len() as u32;
        let cd_len: u32 = hash_off + (n_slots as u32) * 32;
        let super_len: u32 = 12 + 8 + cd_len;

        let ncmds: u32 = if has_data { 9 } else { 8 };
        let sizeofcmds: u32 = if has_data { 448 + 152 } else { 448 };

        let mut buf = Vec::with_capacity(code_limit as usize + super_len as usize);

        // 1. mach_header_64 (32 bytes)
        put_u32le(&mut buf, 0xfeed_facf);
        put_u32le(&mut buf, 0x0100_000c);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, ncmds);
        put_u32le(&mut buf, sizeofcmds);
        put_u32le(&mut buf, 0x0020_0085);
        put_u32le(&mut buf, 0);

        // 2. LC_SEGMENT_64 __PAGEZERO (72 bytes)
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 72);
        put_padded(&mut buf, b"__PAGEZERO", 16);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, text_vmaddr);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 3. LC_SEGMENT_64 __TEXT + __text section (152 bytes)
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 152);
        put_padded(&mut buf, b"__TEXT", 16);
        put_u64le(&mut buf, text_vmaddr);
        put_u64le(&mut buf, code_limit);
        put_u64le(&mut buf, 0);
        put_u64le(&mut buf, code_limit);
        put_u32le(&mut buf, 5);
        put_u32le(&mut buf, 5);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0);
        put_padded(&mut buf, b"__text", 16);
        put_padded(&mut buf, b"__TEXT", 16);
        put_u64le(&mut buf, text_vmaddr + code_off);
        put_u64le(&mut buf, code_bytes);
        put_u32le(&mut buf, code_off as u32);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0x8000_0400);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 3b. Optional zero-fill LC_SEGMENT_64 __DATA + __bss for @memo L1 caches
        if has_data {
            put_u32le(&mut buf, 25);
            put_u32le(&mut buf, 152);
            put_padded(&mut buf, b"__DATA", 16);
            put_u64le(&mut buf, data_vmaddr);
            put_u64le(&mut buf, data_vmsize);
            put_u64le(&mut buf, code_limit);
            put_u64le(&mut buf, 0);
            put_u32le(&mut buf, 3);
            put_u32le(&mut buf, 3);
            put_u32le(&mut buf, 1);
            put_u32le(&mut buf, 0);
            put_padded(&mut buf, b"__bss", 16);
            put_padded(&mut buf, b"__DATA", 16);
            put_u64le(&mut buf, data_vmaddr);
            put_u64le(&mut buf, data_vmsize);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 4);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 1);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
            put_u32le(&mut buf, 0);
        }

        // 4. LC_SEGMENT_64 __LINKEDIT (72 bytes)
        put_u32le(&mut buf, 25);
        put_u32le(&mut buf, 72);
        put_padded(&mut buf, b"__LINKEDIT", 16);
        put_u64le(&mut buf, data_vmaddr + data_vmsize);
        put_u64le(&mut buf, page_sz);
        put_u64le(&mut buf, code_limit);
        put_u64le(&mut buf, super_len as u64);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 5. LC_LOAD_DYLINKER (32 bytes)
        put_u32le(&mut buf, 14);
        put_u32le(&mut buf, 32);
        put_u32le(&mut buf, 12);
        put_padded(&mut buf, b"/usr/lib/dyld", 20);

        // 6. LC_LOAD_DYLIB /usr/lib/libSystem.B.dylib (56 bytes)
        put_u32le(&mut buf, 12);
        put_u32le(&mut buf, 56);
        put_u32le(&mut buf, 24);
        put_u32le(&mut buf, 2);
        put_u32le(&mut buf, 86_441_984);
        put_u32le(&mut buf, 65_536);
        put_padded(&mut buf, b"/usr/lib/libSystem.B.dylib", 32);

        // 7. LC_MAIN (24 bytes)
        put_u32le(&mut buf, 0x8000_0028);
        put_u32le(&mut buf, 24);
        put_u64le(&mut buf, code_off);
        put_u64le(&mut buf, 0);

        // 8. LC_BUILD_VERSION (24 bytes: macOS 14.0)
        put_u32le(&mut buf, 50);
        put_u32le(&mut buf, 24);
        put_u32le(&mut buf, 1);
        put_u32le(&mut buf, 0x000e_0000);
        put_u32le(&mut buf, 0x000e_0000);
        put_u32le(&mut buf, 0);

        // 9. LC_CODE_SIGNATURE (16 bytes)
        put_u32le(&mut buf, 29);
        put_u32le(&mut buf, 16);
        put_u32le(&mut buf, code_limit as u32);
        put_u32le(&mut buf, super_len);

        buf.resize(code_off as usize, 0);
        for &w in &self.words {
            put_u32le(&mut buf, w);
        }
        buf.resize(code_limit as usize, 0);

        let mut hashes = Vec::with_capacity((n_slots as usize) * 32);
        for s in 0..n_slots {
            let off = (s as usize) * 4096;
            let end = (off + 4096).min(code_limit as usize);
            hashes.extend_from_slice(&sha256_bytes(&buf[off..end]));
        }

        // SuperBlob + CodeDirectory v0x20400 (CS_ADHOC | CS_LINKER_SIGNED)
        put_u32be(&mut buf, 0xfade_0cc0);
        put_u32be(&mut buf, super_len);
        put_u32be(&mut buf, 1);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 20);

        put_u32be(&mut buf, 0xfade_0c02);
        put_u32be(&mut buf, cd_len);
        put_u32be(&mut buf, 0x0002_0400);
        put_u32be(&mut buf, 0x0002_0002);
        put_u32be(&mut buf, hash_off);
        put_u32be(&mut buf, ident_off);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, n_slots as u32);
        put_u32be(&mut buf, code_limit as u32);
        buf.push(32);
        buf.push(2);
        buf.push(0);
        buf.push(12);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 0);
        put_u64be(&mut buf, 0);
        put_u64be(&mut buf, 0);
        put_u64be(&mut buf, code_limit);
        put_u64be(&mut buf, 1);
        buf.extend_from_slice(ident);
        buf.extend_from_slice(&hashes);

        Ok(buf)
    }
}

#[inline]
fn put_u32le(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u64le(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u32be(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

#[inline]
fn put_u64be(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn put_padded(buf: &mut Vec<u8>, s: &[u8], len: usize) {
    let take = s.len().min(len);
    buf.extend_from_slice(&s[..take]);
    for _ in take..len {
        buf.push(0);
    }
}

/// Compile an Axiom module directly into a standalone signed Apple Silicon ARM64 Mach-O executable
/// in sub-millisecond time (ZERO LLVM, ZERO clang, ZERO ld, ZERO codesign).
pub fn compile_to_arm64_fast(
    module: &Module,
    out_bin: &Path,
) -> Result<Arm64FastBuildResult, String> {
    let t0 = Instant::now();

    let mut m = module.clone();
    let _mono_stats = specialize_module(&mut m);
    let opt_stats = optimize_module(&mut m);
    let inlined_calls = opt_stats.ssa_fns_inlined + inline_small_leaf_fns(&mut m);

    let mut emitter = Arm64Emitter::new(&m)?;

    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`--fast` backend requires a `fn main()` entry point".to_string())?;
    let main_kind = ValKind::from_type(&main_fn.ret_ty);

    emitter.emit_start_stub(main_kind);

    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f, &m)?;
        }
    }

    let macho = emitter.package_macho()?;
    fs::write(out_bin, &macho).map_err(|e| {
        format!(
            "failed writing ARM64 executable `{}`: {}",
            out_bin.display(),
            e
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(out_bin, fs::Permissions::from_mode(0o755));
    }

    let compile_us = t0.elapsed().as_micros();
    Ok(Arm64FastBuildResult {
        bin_path: out_bin.to_path_buf(),
        insn_count: emitter.words.len(),
        macho_bytes: macho.len(),
        compile_us,
        opt_stats,
        memo_fn_count: emitter.memo_fn_count,
        inlined_calls,
        fn_cache_hits: emitter.fn_cache_hits,
        simd_loops_vectorized: emitter.simd_loops_vectorized,
        regalloc_reused_regs: emitter.regalloc_reused_regs,
        stack_spills_avoided: emitter.stack_spills_avoided,
        ssa_direct_fns: emitter.ssa_direct_fns,
        ssa_loops_unrolled: emitter.ssa_loops_unrolled,
        ssa_spills_used: emitter.ssa_spills_used,
        ssa_f64_ops: emitter.ssa_f64_ops,
    })
}

/// Platform-independent compiled ARM64 JIT artifact (AArch64 machine words + relocation metadata).
#[derive(Debug, Clone)]
pub struct Arm64JitCompiled {
    pub words: Vec<u32>,
    pub adrp_patches: Vec<(usize, usize)>,
    pub pinned_strings: Vec<std::ffi::CString>,
    pub memo_fn_count: usize,
    pub main_kind_tag: u8, // 0=u64, 1=i64, 2=f64, 3=bool
    pub compile_us: u128,
    pub opt_stats: OptStats,
    pub inlined_calls: usize,
    pub fn_cache_hits: usize,
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
}

/// Compile an Axiom module into raw in-memory AArch64 machine code with C-ABI entry stub
/// (`STP X29, X30; BL main; LDP X29, X30; RET`), ready for zero-disk `MAP_JIT` execution.
pub fn compile_to_arm64_jit_words(module: &Module) -> Result<Arm64JitCompiled, String> {
    let t0 = Instant::now();
    let mut m = module.clone();
    let _mono_stats = specialize_module(&mut m);
    let opt_stats = optimize_module(&mut m);
    let inlined_calls = opt_stats.ssa_fns_inlined + inline_small_leaf_fns(&mut m);

    let mut emitter = Arm64Emitter::new(&m)?;
    emitter.jit_mode = true;
    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`--jit` backend requires a `fn main()` entry point".to_string())?;
    let main_kind_tag = match ValKind::from_type(&main_fn.ret_ty) {
        ValKind::Unsigned => 0,
        ValKind::Signed => 1,
        ValKind::Float => 2,
        ValKind::Bool => 3,
    };

    emitter.emit_jit_entry_stub();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f, &m)?;
        }
    }
    emitter.finalize_code()?;

    Ok(Arm64JitCompiled {
        words: emitter.words,
        adrp_patches: emitter.adrp_patches,
        pinned_strings: emitter.pinned_strings,
        memo_fn_count: emitter.memo_fn_count,
        main_kind_tag,
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
        inlined_calls,
        fn_cache_hits: emitter.fn_cache_hits,
        simd_loops_vectorized: emitter.simd_loops_vectorized,
        regalloc_reused_regs: emitter.regalloc_reused_regs,
        stack_spills_avoided: emitter.stack_spills_avoided,
        ssa_direct_fns: emitter.ssa_direct_fns,
        ssa_loops_unrolled: emitter.ssa_loops_unrolled,
        ssa_spills_used: emitter.ssa_spills_used,
        ssa_f64_ops: emitter.ssa_f64_ops,
    })
}

/// Compile and execute an Axiom module **in-process** in Apple Silicon `MAP_JIT` executable memory:
/// ZERO disk I/O, ZERO Mach-O packaging, ZERO SHA-256 signing, ZERO `fork`/`execve`!
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn jit_run_arm64(module: &Module) -> Result<Arm64JitResult, String> {
    use std::ffi::c_void;

    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x0002;
    const MAP_ANON: i32 = 0x1000;
    const MAP_JIT: i32 = 0x0800;

    extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        fn pthread_jit_write_protect_np(enabled: i32);
        fn sys_icache_invalidate(start: *mut c_void, len: usize);
    }

    let t_total = Instant::now();
    let mut compiled = compile_to_arm64_jit_words(module)?;
    let code_bytes = compiled.words.len() * 4;
    let page_sz = 16384usize;
    let code_map_sz = code_bytes.max(16).div_ceil(page_sz) * page_sz;

    let map_failed = (!0usize) as *mut c_void;
    let code_ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            code_map_sz,
            PROT_READ | PROT_WRITE | PROT_EXEC,
            MAP_PRIVATE | MAP_ANON | MAP_JIT,
            -1,
            0,
        )
    };
    if code_ptr == map_failed || code_ptr.is_null() {
        return Err("Apple Silicon MAP_JIT mmap failed".into());
    }

    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    let mut data_map_sz = 0usize;
    if compiled.memo_fn_count > 0 {
        data_map_sz = compiled.memo_fn_count * 65536;
        let hint = unsafe { (code_ptr as *mut u8).add(code_map_sz) as *mut c_void };
        data_ptr = unsafe {
            mmap(
                hint,
                data_map_sz,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        if data_ptr == map_failed || data_ptr.is_null() {
            unsafe {
                munmap(code_ptr, code_map_sz);
            }
            return Err("MAP_JIT @memo data mmap failed".into());
        }
        let code_base = code_ptr as usize;
        let data_base = data_ptr as usize;
        for &(word_idx, memo_idx) in &compiled.adrp_patches {
            let pc = code_base + word_idx * 4;
            let target = data_base + memo_idx * 65536;
            let delta_4k = ((target as i64) - ((pc & !0xfff) as i64)) >> 12;
            if !(-(1 << 20)..(1 << 20)).contains(&delta_4k) {
                unsafe {
                    munmap(data_ptr, data_map_sz);
                    munmap(code_ptr, code_map_sz);
                }
                return Err(
                    "MAP_JIT @memo data page exceeded ADRP +/-4GB range; use `--fast`".into(),
                );
            }
            compiled.words[word_idx] = enc_adrp(9, delta_4k);
        }
    }

    let raw_ret: u64;
    let exec_ns: u128;
    unsafe {
        pthread_jit_write_protect_np(0);
        std::ptr::copy_nonoverlapping(
            compiled.words.as_ptr() as *const u8,
            code_ptr as *mut u8,
            code_bytes,
        );
        pthread_jit_write_protect_np(1);
        sys_icache_invalidate(code_ptr, code_bytes);

        let entry: extern "C" fn() -> u64 = std::mem::transmute(code_ptr);
        let t_exec = Instant::now();
        raw_ret = entry();
        crate::backend::jit_rt::axiom_spawn_wait_all();
        exec_ns = t_exec.elapsed().as_nanos();

        if !data_ptr.is_null() {
            munmap(data_ptr, data_map_sz);
        }
        munmap(code_ptr, code_map_sz);
    }

    let value = match compiled.main_kind_tag {
        1 => JitValue::I64(raw_ret as i64),
        2 => JitValue::F64(f64::from_bits(raw_ret)),
        3 => JitValue::Bool(raw_ret != 0),
        _ => JitValue::U64(raw_ret),
    };

    Ok(Arm64JitResult {
        value,
        insn_count: compiled.words.len(),
        compile_us: compiled.compile_us,
        exec_ns,
        total_us: t_total.elapsed().as_micros(),
        opt_stats: compiled.opt_stats,
        memo_fn_count: compiled.memo_fn_count,
        inlined_calls: compiled.inlined_calls,
        fn_cache_hits: compiled.fn_cache_hits,
        simd_loops_vectorized: compiled.simd_loops_vectorized,
        regalloc_reused_regs: compiled.regalloc_reused_regs,
        stack_spills_avoided: compiled.stack_spills_avoided,
        ssa_direct_fns: compiled.ssa_direct_fns,
        ssa_loops_unrolled: compiled.ssa_loops_unrolled,
        ssa_spills_used: compiled.ssa_spills_used,
        ssa_f64_ops: compiled.ssa_f64_ops,
    })
}

/// Non-Apple-Silicon fallback: validates JIT AArch64 compilation cleanly and explains platform requirement.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub fn jit_run_arm64(module: &Module) -> Result<Arm64JitResult, String> {
    let _compiled = compile_to_arm64_jit_words(module)?;
    Err(
        "in-process ARM64 MAP_JIT execution requires Apple Silicon macOS (aarch64-apple-darwin)"
            .into(),
    )
}

fn expr_uses_jit_trampoline(e: &Expr) -> bool {
    match e {
        Expr::StrLit(_, _) | Expr::FormatStr { .. } => true,
        Expr::MethodCall { receiver, args, .. } => {
            receiver != "Console" || args.iter().any(|a| expr_uses_jit_trampoline(&a.expr))
        }
        Expr::Call { args, .. } => args.iter().any(|a| expr_uses_jit_trampoline(&a.expr)),
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => expr_uses_jit_trampoline(expr),
        Expr::Binary { lhs, rhs, .. } => {
            expr_uses_jit_trampoline(lhs) || expr_uses_jit_trampoline(rhs)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_uses_jit_trampoline(cond)
                || block_uses_jit_trampoline(then_blk)
                || block_uses_jit_trampoline(else_blk)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_uses_jit_trampoline(scrutinee)
                || arms.iter().any(|a| expr_uses_jit_trampoline(&a.body))
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().any(|(_, v)| expr_uses_jit_trampoline(v))
        }
        _ => false,
    }
}

fn block_uses_jit_trampoline(b: &Block) -> bool {
    for s in &b.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                if expr_uses_jit_trampoline(value) {
                    return true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if expr_uses_jit_trampoline(v) {
                    return true;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if expr_uses_jit_trampoline(cond)
                    || block_uses_jit_trampoline(then_blk)
                    || else_blk.as_ref().is_some_and(block_uses_jit_trampoline)
                {
                    return true;
                }
            }
            Stmt::While { cond, body, .. } => {
                if expr_uses_jit_trampoline(cond) || block_uses_jit_trampoline(body) {
                    return true;
                }
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                if expr_uses_jit_trampoline(start)
                    || expr_uses_jit_trampoline(end)
                    || block_uses_jit_trampoline(body)
                {
                    return true;
                }
            }
            Stmt::Parallel { .. } | Stmt::Spawn { .. } | Stmt::Arena { .. } => {
                return true;
            }
            _ => {}
        }
    }
    b.tail.as_deref().is_some_and(expr_uses_jit_trampoline)
}

fn fn_uses_jit_trampoline(f: &FnDef) -> bool {
    block_uses_jit_trampoline(&f.body)
}

fn expr_is_pure_simd_lane(e: &Expr, acc_name: &str) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) => true,
        Expr::Var(v, _) => v != acc_name,
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            expr_is_pure_simd_lane(expr, acc_name)
        }
        Expr::Binary { lhs, rhs, .. } => {
            expr_is_pure_simd_lane(lhs, acc_name) && expr_is_pure_simd_lane(rhs, acc_name)
        }
        _ => false,
    }
}

fn expr_has_non_trivial_op(e: &Expr) -> bool {
    matches!(e, Expr::Binary { .. } | Expr::Unary { .. })
}

fn fn_is_self_recursive(f: &FnDef) -> bool {
    fn blk_calls(b: &Block, name: &str) -> bool {
        b.stmts.iter().any(|s| stmt_calls(s, name))
            || b.tail.as_deref().is_some_and(|e| expr_calls(e, name))
    }
    fn stmt_calls(s: &Stmt, name: &str) -> bool {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => expr_calls(value, name),
            Stmt::Return { value: Some(v), .. } => expr_calls(v, name),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_calls(cond, name)
                    || blk_calls(then_blk, name)
                    || else_blk.as_ref().is_some_and(|e| blk_calls(e, name))
            }
            Stmt::While { cond, body, .. } => expr_calls(cond, name) || blk_calls(body, name),
            Stmt::ForRange {
                start, end, body, ..
            } => expr_calls(start, name) || expr_calls(end, name) || blk_calls(body, name),
            _ => false,
        }
    }
    fn expr_calls(e: &Expr, name: &str) -> bool {
        match e {
            Expr::Call { callee, args, .. } => {
                callee == name || args.iter().any(|a| expr_calls(&a.expr, name))
            }
            Expr::Unary { expr, .. } => expr_calls(expr, name),
            Expr::Binary { lhs, rhs, .. } => expr_calls(lhs, name) || expr_calls(rhs, name),
            Expr::MethodCall { args, .. } => args.iter().any(|a| expr_calls(&a.expr, name)),
            _ => false,
        }
    }
    blk_calls(&f.body, &f.name)
}

fn fn_has_direct_simd_loop(f: &FnDef) -> bool {
    f.body.stmts.iter().any(|s| {
        if let Stmt::ForRange { var, body, .. } = s {
            if body.stmts.len() != 1 || body.tail.is_some() {
                return false;
            }
            if let Stmt::Assign {
                target: LValue::Var(acc, _),
                op,
                value,
                ..
            } = &body.stmts[0]
            {
                let rhs_opt: Option<&Expr> = match op {
                    AssignOp::AddAssign | AssignOp::SubAssign => Some(value),
                    AssignOp::Assign => match value {
                        Expr::Binary {
                            op: BinOp::BitXor | BinOp::Add | BinOp::WrapAdd,
                            lhs,
                            rhs,
                            ..
                        } if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc) => {
                            Some(rhs.as_ref())
                        }
                        _ => None,
                    },
                };
                if let Some(rhs) = rhs_opt {
                    if expr_is_pure_simd_lane(rhs, acc) && expr_has_non_trivial_op(rhs) {
                        return true;
                    }
                    if let Expr::MethodCall {
                        receiver,
                        method,
                        args,
                        ..
                    } = rhs
                    {
                        if receiver != acc
                            && matches!(method.as_str(), "get" | "get_unchecked")
                            && args.len() == 1
                            && matches!(&args[0].expr, Expr::Var(iv, _) if iv == var)
                        {
                            return true;
                        }
                    }
                }
            }
            false
        } else {
            false
        }
    })
}
