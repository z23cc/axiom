//! Ultra-Fast Stage-0 Direct Native ARM64 (AArch64) Mach-O Executable & `MAP_JIT` Backend.
//!
//! Compiles Axiom modules directly from unified Middle-End SSA IR (`SsaFn`) to standalone signed
//! Apple Silicon ARM64 Mach-O executables (`--fast`) or in-process `MAP_JIT` machine code (`--jit`)
//! in **< 0.3 milliseconds** with **ZERO `clang`, ZERO `ld`, ZERO `codesign`, ZERO LLVM, ZERO AST fallback**!

mod fn_cache;
mod full_ssa;
mod macho;

pub use fn_cache::fn_cache_disk_path;

use crate::ast::*;
use crate::backend::codegen_ssa_arm64::{
    emit_ssa_fn_arm64_obj, emit_ssa_fn_arm64_with_rt,
    is_ssa_direct_arm64_eligible_with_rt as is_direct_eligible,
};
use crate::backend::layout::NativeTypeLayout;
use crate::egraph::{optimize_module_for_codegen, OptStats};
use crate::frontend::fn_key::{codegen_keys, Digest};
use crate::mono::specialize_module;
use crate::opt::ssa::{detect_ssa_simd_loops, SsaFn, SsaLowering, SsaOp};
use crate::sha256::sha256_bytes;
use fn_cache::{CachedFnCode, Mode};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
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
    /// Exact Mach-O virtual PC spans `(fn_name, pc_start, pc_end)` for `AXDBG01` debug maps.
    pub fn_pc_ranges: Vec<(String, u64, u64)>,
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
fn checked_enc_b(from: usize, to: usize) -> Result<u32, String> {
    let delta = (to as isize) - (from as isize);
    if !(-(1 << 25)..(1 << 25)).contains(&delta) {
        return Err(format!(
            "ARM64 branch offset ({} bytes) exceeds ±128MB architectural limit",
            delta * 4
        ));
    }
    Ok(0x1400_0000 | ((delta as u32) & 0x03ff_ffff))
}

#[inline]
fn checked_enc_bl(from: usize, to: usize) -> Result<u32, String> {
    let delta = (to as isize) - (from as isize);
    if !(-(1 << 25)..(1 << 25)).contains(&delta) {
        return Err(format!(
            "ARM64 call offset ({} bytes) exceeds ±128MB architectural limit",
            delta * 4
        ));
    }
    Ok(0x9400_0000 | ((delta as u32) & 0x03ff_ffff))
}

#[inline]
fn enc_b_cond(from: usize, to: usize, cond: u32) -> u32 {
    let delta = (to as isize) - (from as isize);
    0x5400_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (cond & 0xf)
}

#[inline]
fn checked_enc_b_cond(from: usize, to: usize, cond: u32) -> Result<u32, String> {
    let delta = (to as isize) - (from as isize);
    if !(-(1 << 18)..(1 << 18)).contains(&delta) {
        return Err(format!(
            "ARM64 conditional branch offset ({} bytes) exceeds ±1MB architectural limit — use default `axiom build`",
            delta * 4
        ));
    }
    Ok(0x5400_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (cond & 0xf))
}

#[inline]
fn checked_enc_cbz(rt: u32, from: usize, to: usize) -> Result<u32, String> {
    let delta = (to as isize) - (from as isize);
    if !(-(1 << 18)..(1 << 18)).contains(&delta) {
        return Err(format!(
            "ARM64 conditional branch offset ({} bytes) exceeds ±1MB architectural limit — use default `axiom build`",
            delta * 4
        ));
    }
    Ok(0xb400_0000 | (((delta as u32) & 0x0007_ffff) << 5) | (rt & 31))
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
fn checked_enc_adrp_add(
    rd: u32,
    base_off: usize,
    site_word: usize,
    target_word: usize,
) -> Result<(u32, u32), String> {
    let pc = (base_off + site_word * 4) as i64;
    let target = (base_off + target_word * 4) as i64;
    let delta_4k = (target >> 12) - (pc >> 12);
    if !(-(1 << 20)..(1 << 20)).contains(&delta_4k) {
        return Err(format!(
            "ARM64 ADRP page offset ({delta_4k} pages) exceeds ±4GB architectural limit"
        ));
    }
    let page_off = (target & 0xfff) as u32;
    let adrp = enc_adrp(rd, delta_4k);
    let add = 0x9100_0000 | (page_off << 10) | ((rd & 31) << 5) | (rd & 31);
    Ok((adrp, add))
}

#[inline]
fn enc_adrp(rd: u32, delta_4k_pages: i64) -> u32 {
    let p = delta_4k_pages as u32;
    let immlo = p & 3;
    let immhi = (p >> 2) & 0x7ffff;
    0x9000_0000 | (immlo << 29) | (immhi << 5) | (rd & 31)
}

// ============================================================================
// Pure-SSA Inspection Helpers (ZERO AST traversal!)
// ============================================================================

fn ssa_is_self_recursive(ssa: &SsaFn) -> bool {
    ssa.blocks.iter().any(|bb| {
        bb.insts
            .iter()
            .any(|i| matches!(&i.op, SsaOp::Call { callee, .. } if callee == &ssa.name))
    })
}

/// Whether `--jit` and `--fast` can emit different code for this function.
fn ssa_is_mode_dependent(ssa: &SsaFn) -> bool {
    ssa_uses_jit_trampoline(ssa)
        || ssa.blocks.iter().any(|bb| {
            bb.insts
                .iter()
                .any(|inst| matches!(inst.op, SsaOp::Print { .. }))
        })
}

fn ssa_uses_jit_trampoline(ssa: &SsaFn) -> bool {
    ssa.blocks.iter().any(|bb| {
        bb.insts.iter().any(|i| {
            matches!(
                i.op,
                SsaOp::ConstStr(_)
                    | SsaOp::FnAddr(_)
                    | SsaOp::RuntimeCall { .. }
                    | SsaOp::ExternCall { .. }
                    | SsaOp::VecGet { .. }
                    | SsaOp::VecSet { .. }
                    | SsaOp::VecLen { .. }
                    | SsaOp::MethodCall { .. }
                    | SsaOp::ParForCall { .. }
                    | SsaOp::ParallelCall { .. }
                    | SsaOp::SpawnCall { .. }
            )
        })
    })
}

// ============================================================================
// Direct ARM64 Compiler Context (100% Unified SSA)
// ============================================================================

struct CompiledArm64Fn {
    name: String,
    words: Vec<u32>,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>,
    adrp_patches: Vec<(usize, usize)>,
    str_patches: Vec<(usize, Vec<u8>)>,
    pinned_strings: Vec<std::ffi::CString>,
    new_cache_entries: Vec<(Digest, Mode, CachedFnCode)>,
    needs_print_u64: bool,
    needs_print_i64: bool,
    needs_print_f64: bool,
    simd_loops_vectorized: usize,
    regalloc_reused_regs: usize,
    stack_spills_avoided: usize,
    ssa_direct_fns: usize,
    ssa_loops_unrolled: usize,
    ssa_spills_used: usize,
    ssa_f64_ops: usize,
    ssa_opt_stats: OptStats,
}

struct Arm64Emitter {
    words: Vec<u32>,
    fn_offsets: HashMap<String, usize>,
    layout: NativeTypeLayout,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>,
    adrp_patches: Vec<(usize, usize)>,
    str_patches: Vec<(usize, Vec<u8>)>,
    memo_fn_count: usize,
    fn_cache_hits: usize,
    simd_loops_vectorized: usize,
    regalloc_reused_regs: usize,
    stack_spills_avoided: usize,
    ssa_direct_fns: usize,
    ssa_loops_unrolled: usize,
    ssa_spills_used: usize,
    ssa_f64_ops: usize,
    par_counter: usize,
    new_cache_entries: Vec<(Digest, Mode, CachedFnCode)>,
    needs_print_u64: bool,
    needs_print_i64: bool,
    needs_print_f64: bool,
    jit_mode: bool,
    obj_mode: bool,
    obj_ext_calls: Vec<(usize, String)>,
    cur_fn_used_abs_addr: bool,
    pinned_strings: Vec<std::ffi::CString>,
    jit_str_patches: Vec<(usize, Vec<u8>)>,
    jit_rt_patches: Vec<(usize, String)>,
    reg_cache: crate::backend::layout::FullSsaRegCache,
    ssa_opt_stats: OptStats,
    proven_fns: BTreeSet<String>,
    current_fn_fast_math: bool,
}

impl Arm64Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        for item in &m.items {
            if let Item::Table(t) = item {
                return Err(format!(
                    "`--fast` direct ARM64 backend does not support SoA table `{}` yet — use default `axiom build` (LLVM + Metal/SQLite runtime)",
                    t.name
                ));
            }
        }
        let layout = NativeTypeLayout::from_module(m, "--fast")?;

        Ok(Self {
            words: Vec::with_capacity(512),
            fn_offsets: HashMap::new(),
            layout,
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
            par_counter: 0,
            new_cache_entries: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            needs_print_f64: false,
            jit_mode: false,
            obj_mode: false,
            obj_ext_calls: Vec::new(),
            cur_fn_used_abs_addr: false,
            pinned_strings: Vec::new(),
            jit_str_patches: Vec::new(),
            jit_rt_patches: Vec::new(),
            reg_cache: crate::backend::layout::FullSsaRegCache::new(&[
                19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
            ]),
            ssa_opt_stats: OptStats::default(),
            proven_fns: BTreeSet::new(),
            current_fn_fast_math: false,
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
            self.emit(0xf2a0_0000 | (p1 << 5));
        }
        if p2 != 0 {
            self.emit(0xf2c0_0000 | (p2 << 5));
        }
        if p3 != 0 {
            self.emit(0xf2e0_0000 | (p3 << 5));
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

    fn emit_write_literal(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
        let adr_idx = self.emit(0); // ADRP X1, str_pool@PAGE (patched!)
        self.emit(0); // ADD X1, X1, str_pool@PAGEOFF (patched!)
        self.str_patches.push((adr_idx, bytes.to_vec()));
        self.emit_imm64_reg(2, bytes.len() as u64);
        self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
        self.emit(0xd400_1001); // SVC #0x80
    }

    fn emit_print_int_helper(&mut self, name: &str, signed: bool) {
        let off = self.words.len();
        self.fn_offsets.insert(name.to_string(), off);
        self.emit(0xa9bf_7bfd);
        self.emit(0xa9bf_53f3);
        self.emit(0xa9bf_5bf5);
        self.emit(0xa9bf_63f7);
        self.emit(0xa9bf_6bf9);
        self.emit(enc_mov_reg(19, 0));
        self.emit(0xd100_83ff);
        self.emit(0x9100_83f7);
        self.emit(enc_mov_reg(24, 23));
        if signed {
            self.emit(enc_mov_reg(25, 19));
            self.emit(0xb6f8_0053);
            self.emit(enc_neg_reg(19, 19));
        }
        self.emit(0xd280_0154);
        let digit_loop = self.words.len();
        self.emit(enc_udiv(21, 19, 20));
        self.emit(enc_msub(22, 21, 20, 19));
        self.emit(enc_add_imm(22, 22, 48));
        self.emit(0x381f_fef6);
        self.emit(enc_mov_reg(19, 21));
        let cbnz_idx = self.words.len();
        self.emit(enc_cbnz(19, cbnz_idx, digit_loop));
        if signed {
            self.emit(0xb6f8_0079);
            self.emit(0x5280_05b6);
            self.emit(0x381f_fef6);
        }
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

    fn emit_print_f64_helper(&mut self) {
        let off = self.words.len();
        self.fn_offsets.insert("__axiom_print_f64".to_string(), off);
        self.emit(0xa9bf_7bfd);
        self.emit(0xa9bf_53f3);
        self.emit(0xa9bf_5bf5);
        self.emit(0xa9bf_63f7);
        self.emit(0xa9bf_6bf9);
        self.emit(enc_mov_reg(25, 0));
        self.emit(enc_fmov_d_from_x(0, 0));
        self.emit(0x1e60_c000); // FABS D0, D0
        self.emit_imm64_reg(1, 100.0f64.to_bits());
        self.emit(enc_fmov_d_from_x(1, 1));
        self.emit(0x1e60_0820); // FMUL D0, D1, D0
        self.emit_imm64_reg(1, 0.5f64.to_bits());
        self.emit(enc_fmov_d_from_x(1, 1));
        self.emit(0x1e60_2820); // FADD D0, D1, D0
        self.emit(0x9e78_0013); // FCVTZS X19, D0

        self.emit(0xd100_83ff);
        self.emit(0x9100_83f7);
        self.emit(enc_mov_reg(24, 23));
        self.emit(0xd280_0154);

        for _ in 0..2 {
            self.emit(enc_udiv(21, 19, 20));
            self.emit(enc_msub(22, 21, 20, 19));
            self.emit(enc_add_imm(22, 22, 48));
            self.emit(0x381f_fef6);
            self.emit(enc_mov_reg(19, 21));
        }
        self.emit(0x5280_05d6);
        self.emit(0x381f_fef6);

        let digit_loop = self.words.len();
        self.emit(enc_udiv(21, 19, 20));
        self.emit(enc_msub(22, 21, 20, 19));
        self.emit(enc_add_imm(22, 22, 48));
        self.emit(0x381f_fef6);
        self.emit(enc_mov_reg(19, 21));
        let cbnz_idx = self.words.len();
        self.emit(enc_cbnz(19, cbnz_idx, digit_loop));

        self.emit(0xb6f8_0079);
        self.emit(0x5280_05b6);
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
        self.emit(enc_mov_reg(19, 0));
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

    fn emit_jit_entry_stub(&mut self, entry: &str) {
        self.emit(0xa9bf_7bfd); // STP X29, X30, [SP, #-16]!
        let call_site = self.emit(0);
        self.call_patches.push((call_site, entry.to_owned()));
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    fn new_scratch(layout: NativeTypeLayout, jit_mode: bool) -> Self {
        Self {
            words: Vec::with_capacity(256),
            fn_offsets: HashMap::new(),
            layout,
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
            par_counter: 0,
            new_cache_entries: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            needs_print_f64: false,
            jit_mode,
            obj_mode: false,
            obj_ext_calls: Vec::new(),
            cur_fn_used_abs_addr: false,
            pinned_strings: Vec::new(),
            jit_str_patches: Vec::new(),
            jit_rt_patches: Vec::new(),
            reg_cache: crate::backend::layout::FullSsaRegCache::new(&[
                19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
            ]),
            ssa_opt_stats: OptStats::default(),
            proven_fns: BTreeSet::new(),
            current_fn_fast_math: false,
        }
    }

    fn take_compiled_fn(&mut self, name: String) -> CompiledArm64Fn {
        self.fn_offsets.clear();
        CompiledArm64Fn {
            name,
            words: std::mem::take(&mut self.words),
            call_patches: std::mem::take(&mut self.call_patches),
            fn_addr_patches: std::mem::take(&mut self.fn_addr_patches),
            adrp_patches: std::mem::take(&mut self.adrp_patches),
            str_patches: std::mem::take(&mut self.str_patches),
            pinned_strings: std::mem::take(&mut self.pinned_strings),
            new_cache_entries: std::mem::take(&mut self.new_cache_entries),
            needs_print_u64: std::mem::take(&mut self.needs_print_u64),
            needs_print_i64: std::mem::take(&mut self.needs_print_i64),
            needs_print_f64: std::mem::take(&mut self.needs_print_f64),
            simd_loops_vectorized: std::mem::take(&mut self.simd_loops_vectorized),
            regalloc_reused_regs: std::mem::take(&mut self.regalloc_reused_regs),
            stack_spills_avoided: std::mem::take(&mut self.stack_spills_avoided),
            ssa_direct_fns: std::mem::take(&mut self.ssa_direct_fns),
            ssa_loops_unrolled: std::mem::take(&mut self.ssa_loops_unrolled),
            ssa_spills_used: std::mem::take(&mut self.ssa_spills_used),
            ssa_f64_ops: std::mem::take(&mut self.ssa_f64_ops),
            ssa_opt_stats: std::mem::take(&mut self.ssa_opt_stats),
        }
    }

    fn append_compiled_fn(&mut self, out: CompiledArm64Fn) {
        let f_off = self.words.len();
        self.fn_offsets.insert(out.name, f_off);
        self.words.extend(out.words);
        self.call_patches
            .extend(out.call_patches.into_iter().map(|(at, c)| (f_off + at, c)));
        self.fn_addr_patches.extend(
            out.fn_addr_patches
                .into_iter()
                .map(|(at, c)| (f_off + at, c)),
        );
        self.adrp_patches
            .extend(out.adrp_patches.into_iter().map(|(at, m)| (f_off + at, m)));
        self.str_patches
            .extend(out.str_patches.into_iter().map(|(at, b)| (f_off + at, b)));
        self.pinned_strings.extend(out.pinned_strings);
        self.new_cache_entries.extend(out.new_cache_entries);
        self.needs_print_u64 |= out.needs_print_u64;
        self.needs_print_i64 |= out.needs_print_i64;
        self.needs_print_f64 |= out.needs_print_f64;
        self.simd_loops_vectorized += out.simd_loops_vectorized;
        self.regalloc_reused_regs += out.regalloc_reused_regs;
        self.stack_spills_avoided += out.stack_spills_avoided;
        self.ssa_direct_fns += out.ssa_direct_fns;
        self.ssa_loops_unrolled += out.ssa_loops_unrolled;
        self.ssa_spills_used += out.ssa_spills_used;
        self.ssa_f64_ops += out.ssa_f64_ops;
        self.ssa_opt_stats.merge_ssa_stats(&out.ssa_opt_stats);
    }

    /// Compile every function, reusing cached code where the key matches and parallelizing
    /// large cold builds across CPU cores while preserving deterministic module order.
    fn emit_functions(&mut self, m: &Module) -> Result<(), String> {
        let lowering = SsaLowering::new(m);
        let keys = codegen_keys(m, |name| lowering.is_pure(name));
        let eligible: Vec<(&FnDef, &Digest)> = m
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .zip(&keys)
            .filter(|(f, _)| f.type_params.is_empty())
            .map(|(f, k)| (f, &k.key))
            .collect();

        let max_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8);

        if self.obj_mode || eligible.len() < 16 || max_threads <= 1 {
            for (f, key) in eligible {
                self.emit_function(f, &lowering, key)?;
            }
            if !self.obj_mode {
                fn_cache::store(&self.new_cache_entries);
            }
            return Ok(());
        }

        enum Slot<'a> {
            Hit(String, CachedFnCode),
            Miss(usize),
            Serial(&'a FnDef, &'a Digest),
        }

        let mut slots: Vec<Slot<'_>> = Vec::with_capacity(eligible.len());
        let mut misses: Vec<(&FnDef, &Digest)> = Vec::new();
        for (f, key) in eligible {
            if f.memo
                || self.proven_fns.contains(&f.name)
                || crate::backend::layout::fn_uses_outlined_workers(f)
            {
                slots.push(Slot::Serial(f, key));
                continue;
            }
            if let Some(hit) = fn_cache::lookup(key, self.jit_mode) {
                slots.push(Slot::Hit(f.name.clone(), hit));
            } else {
                let idx = misses.len();
                misses.push((f, key));
                slots.push(Slot::Miss(idx));
            }
        }

        if misses.len() < 16 {
            for slot in slots {
                match slot {
                    Slot::Hit(name, hit) => {
                        let f_off = self.words.len();
                        self.fn_offsets.insert(name, f_off);
                        self.append_cached(f_off, None, hit);
                    }
                    Slot::Miss(idx) => {
                        let (f, key) = misses[idx];
                        self.emit_function(f, &lowering, key)?;
                    }
                    Slot::Serial(f, key) => {
                        self.emit_function(f, &lowering, key)?;
                    }
                }
            }
            fn_cache::store(&self.new_cache_entries);
            return Ok(());
        }

        let n_threads = max_threads.min(misses.len() / 4).max(1);
        let chunk_len = misses.len().div_ceil(n_threads);
        let layout_template = &self.layout;
        let jit_mode = self.jit_mode;
        let lowering_ref = &lowering;

        let compiled_chunks: Vec<Result<Vec<CompiledArm64Fn>, String>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(n_threads);
            for chunk in misses.chunks(chunk_len) {
                handles.push(s.spawn(move || {
                    let mut scratch = Arm64Emitter::new_scratch(layout_template.clone(), jit_mode);
                    let mut out = Vec::with_capacity(chunk.len());
                    for &(f, key) in chunk {
                        scratch.emit_function_uncached(f, lowering_ref, key, None)?;
                        out.push(scratch.take_compiled_fn(f.name.clone()));
                    }
                    Ok(out)
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().expect("arm64 parallel codegen worker panicked"))
                .collect()
        });

        let mut compiled_all: Vec<Option<CompiledArm64Fn>> = Vec::with_capacity(misses.len());
        for chunk_res in compiled_chunks {
            for item in chunk_res? {
                compiled_all.push(Some(item));
            }
        }

        for slot in slots {
            match slot {
                Slot::Hit(name, hit) => {
                    let f_off = self.words.len();
                    self.fn_offsets.insert(name, f_off);
                    self.append_cached(f_off, None, hit);
                }
                Slot::Miss(idx) => {
                    let out = compiled_all[idx].take().expect("compiled arm64 fn");
                    self.append_compiled_fn(out);
                }
                Slot::Serial(f, key) => {
                    self.emit_function(f, &lowering, key)?;
                }
            }
        }

        fn_cache::store(&self.new_cache_entries);
        Ok(())
    }

    fn append_cached(&mut self, f_off: usize, memo_idx: Option<usize>, mut hit: CachedFnCode) {
        let mut local_pins = Vec::new();
        if relocate_arm64_jit_patches(
            &mut hit.words,
            &hit.jit_str_patches,
            &hit.jit_rt_patches,
            &mut local_pins,
        )
        .is_none()
        {
            return;
        }
        self.pinned_strings.extend(local_pins);
        self.words.extend(hit.words);
        self.call_patches.extend(
            hit.call_patches
                .into_iter()
                .map(|(at, callee)| (f_off + at, callee)),
        );
        if let Some(midx) = memo_idx {
            self.adrp_patches
                .extend(hit.adrp_patches.iter().map(|at| (f_off + at, midx)));
        }
        self.str_patches.extend(
            hit.str_patches
                .into_iter()
                .map(|(at, bytes)| (f_off + at, bytes)),
        );
        self.needs_print_u64 |= hit.needs_print_u64;
        self.needs_print_i64 |= hit.needs_print_i64;
        self.needs_print_f64 |= hit.needs_print_f64;
        self.simd_loops_vectorized += hit.simd_loops as usize;
        self.regalloc_reused_regs += hit.regalloc_reused as usize;
        self.stack_spills_avoided += hit.spills_avoided as usize;
        self.ssa_direct_fns += usize::from(hit.ssa_direct);
        self.ssa_loops_unrolled += hit.ssa_loops_unrolled as usize;
        self.ssa_spills_used += hit.ssa_spills_used as usize;
        self.ssa_f64_ops += hit.ssa_f64_ops as usize;
        self.fn_cache_hits += 1;
    }

    fn emit_function(
        &mut self,
        f: &FnDef,
        lowering: &SsaLowering,
        key: &Digest,
    ) -> Result<(), String> {
        let param_slots: usize = f
            .params
            .iter()
            .map(|p| {
                if p.mode == ParamMode::Mut {
                    1
                } else {
                    self.layout.type_expr_word_width(&p.ty)
                }
            })
            .sum();
        let f_off = self.words.len();
        self.fn_offsets.insert(f.name.clone(), f_off);

        let ret_words = self.layout.type_expr_word_width(&f.ret_ty);
        let memo_scalar = |t: &TypeExpr| {
            matches!(
                t,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
            )
        };
        let memo_idx = if f.memo
            && f.params.len() == 1
            && f.params[0].mode == ParamMode::Read
            && memo_scalar(&f.params[0].ty)
            && memo_scalar(&f.ret_ty)
            && param_slots == 1
            && ret_words == 1
        {
            let idx = self.memo_fn_count;
            self.memo_fn_count += 1;
            Some(idx)
        } else {
            None
        };

        let is_proven = self.proven_fns.contains(&f.name);
        // Look up before lowering: a hit skips all per-function work (in `obj_mode`, only
        // accept pure position-independent entries with no embedded JIT/ADRP/string patches).
        if !is_proven {
            if let Some(hit) = fn_cache::lookup(key, self.jit_mode) {
                let obj_safe = !self.obj_mode
                    || (hit.ssa_direct
                        && hit.jit_rt_patches.is_empty()
                        && hit.str_patches.is_empty()
                        && hit.adrp_patches.is_empty()
                        && hit.jit_str_patches.is_empty());
                if obj_safe {
                    self.append_cached(f_off, memo_idx, hit);
                    return Ok(());
                }
            }
        }

        self.emit_function_uncached(f, lowering, key, memo_idx)
    }

    fn emit_function_uncached(
        &mut self,
        f: &FnDef,
        lowering: &SsaLowering,
        key: &Digest,
        memo_idx: Option<usize>,
    ) -> Result<(), String> {
        let f_off = self.words.len();
        let is_proven = self.proven_fns.contains(&f.name);
        self.current_fn_fast_math = f.fast_math;

        // Fast-path BEFORE `lower_full`: when `f` has no memo, no self-recursion, and no SIMD
        // reduction candidate, try SSA-Direct immediately (including `--fast` `obj_mode`!).
        let mut tried_direct = false;
        if memo_idx.is_none()
            && !crate::opt::ssa::simd::fn_has_direct_self_call(f)
            && !crate::opt::ssa::simd::fn_may_have_simd_loop(f)
        {
            tried_direct = true;
            if let Some(ssa_fn) = lowering.for_codegen_with_proof(f, is_proven) {
                self.ssa_opt_stats.record_ssa_fn_stats(&ssa_fn);
                let ssa_code_opt = if self.obj_mode {
                    emit_ssa_fn_arm64_obj(&ssa_fn)
                } else {
                    emit_ssa_fn_arm64_with_rt(&ssa_fn, self.jit_mode)
                };
                if let Some(ssa_code) = ssa_code_opt {
                    let used_jit_rt = ssa_code.uses_jit_rt || !ssa_code.ext_call_patches.is_empty();
                    let use_fn_cache =
                        !is_proven && (!self.jit_mode || !ssa_uses_jit_trampoline(&ssa_fn));
                    self.words.extend_from_slice(&ssa_code.words);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((f_off + *rel, callee.clone()));
                    }
                    for (rel, sym) in &ssa_code.ext_call_patches {
                        let msym = if sym.starts_with('_') {
                            sym.clone()
                        } else {
                            format!("_{sym}")
                        };
                        self.obj_ext_calls.push((f_off + *rel, msym));
                    }
                    self.ssa_direct_fns += 1;
                    self.simd_loops_vectorized += ssa_code.loops_vectorized;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    if use_fn_cache && !used_jit_rt {
                        // Successful emission already checked eligibility in this mode.
                        let cache_mode = if ssa_is_mode_dependent(&ssa_fn)
                            || !is_direct_eligible(&ssa_fn, !(self.jit_mode || self.obj_mode))
                        {
                            Mode::of(self.jit_mode)
                        } else {
                            Mode::Shared
                        };
                        let entry = CachedFnCode {
                            words: ssa_code.words,
                            call_patches: ssa_code.call_patches,
                            adrp_patches: Vec::new(),
                            str_patches: Vec::new(),
                            jit_str_patches: Vec::new(),
                            jit_rt_patches: Vec::new(),
                            needs_print_u64: false,
                            needs_print_i64: false,
                            needs_print_f64: false,
                            simd_loops: ssa_code.loops_vectorized as u32,
                            regalloc_reused: ssa_code.reused_regs as u32,
                            spills_avoided: ssa_code.spills_avoided as u32,
                            ssa_direct: true,
                            ssa_loops_unrolled: ssa_code.loops_unrolled as u32,
                            ssa_spills_used: ssa_code.spills_used as u32,
                            ssa_f64_ops: ssa_code.f64_ops as u32,
                        };
                        self.new_cache_entries.push((*key, cache_mode, entry));
                    }
                    return Ok(());
                }
            }
        }

        // Lower 100% of Axiom constructs into unified Middle-End SSA IR
        let (full_ssa, extra_workers) = lowering.lower_full(f, is_proven, &mut self.par_counter)?;

        let use_fn_cache = !is_proven
            && !self.obj_mode
            && (!self.jit_mode || !ssa_uses_jit_trampoline(&full_ssa))
            && extra_workers.is_empty();

        // Fast-path for SIMD-candidate or promoted Full-SSA functions (`break`/`continue` loops, etc.)
        // that turned out not to vectorize: try `SSA-Direct` directly on promoted `full_ssa` first,
        // falling back to `for_codegen_with_proof` when not yet tried.
        let with_rt = self.jit_mode || self.obj_mode;
        let simd_loops = detect_ssa_simd_loops(&full_ssa, with_rt);
        let can_try_direct = memo_idx.is_none()
            && !ssa_is_self_recursive(&full_ssa)
            && simd_loops.is_empty()
            && extra_workers.is_empty();
        // Borrow the promoted IR. Keep the alternate lowering alive only when needed.
        let promoted = can_try_direct && is_direct_eligible(&full_ssa, with_rt);
        let alternate = if can_try_direct && !promoted && !tried_direct {
            lowering.for_codegen_with_proof(f, is_proven)
        } else {
            None
        };
        let direct_candidate = promoted.then_some(&full_ssa).or(alternate.as_ref());
        let cache_mode = if ssa_is_mode_dependent(&full_ssa)
            || direct_candidate.is_some_and(|s| {
                (promoted || is_direct_eligible(s, with_rt)) != is_direct_eligible(s, !with_rt)
            }) {
            Mode::of(self.jit_mode)
        } else {
            Mode::Shared
        };
        if let Some(ssa_fn) = direct_candidate {
            self.ssa_opt_stats.record_ssa_fn_stats(ssa_fn);
            let ssa_code_opt = if self.obj_mode {
                emit_ssa_fn_arm64_obj(ssa_fn)
            } else {
                emit_ssa_fn_arm64_with_rt(ssa_fn, self.jit_mode)
            };
            if let Some(ssa_code) = ssa_code_opt {
                let used_jit_rt = ssa_code.uses_jit_rt || !ssa_code.ext_call_patches.is_empty();
                self.words.extend_from_slice(&ssa_code.words);
                for (rel, callee) in &ssa_code.call_patches {
                    self.call_patches.push((f_off + *rel, callee.clone()));
                }
                for (rel, sym) in &ssa_code.ext_call_patches {
                    let msym = if sym.starts_with('_') {
                        sym.clone()
                    } else {
                        format!("_{sym}")
                    };
                    self.obj_ext_calls.push((f_off + *rel, msym));
                }
                self.ssa_direct_fns += 1;
                self.simd_loops_vectorized += ssa_code.loops_vectorized;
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
                        jit_str_patches: Vec::new(),
                        jit_rt_patches: Vec::new(),
                        needs_print_u64: false,
                        needs_print_i64: false,
                        needs_print_f64: false,
                        simd_loops: ssa_code.loops_vectorized as u32,
                        regalloc_reused: ssa_code.reused_regs as u32,
                        spills_avoided: ssa_code.spills_avoided as u32,
                        ssa_direct: true,
                        ssa_loops_unrolled: ssa_code.loops_unrolled as u32,
                        ssa_spills_used: ssa_code.spills_used as u32,
                        ssa_f64_ops: ssa_code.f64_ops as u32,
                    };
                    self.new_cache_entries.push((*key, cache_mode, entry));
                }
                return Ok(());
            }
        }

        // General Full-SSA ARM64 Emitter (handles 100% of remaining functions — ZERO AST fallback!)
        let call_start = self.call_patches.len();
        let fn_addr_start = self.fn_addr_patches.len();
        let adrp_start = self.adrp_patches.len();
        let str_start = self.str_patches.len();
        let jit_str_start = self.jit_str_patches.len();
        let jit_rt_start = self.jit_rt_patches.len();
        let simd_start = self.simd_loops_vectorized;
        let reg_start = self.regalloc_reused_regs;
        let spill_start = self.stack_spills_avoided;
        let f64_start = self.ssa_f64_ops;
        let prev_u64 = self.needs_print_u64;
        let prev_i64 = self.needs_print_i64;
        let prev_f64 = self.needs_print_f64;
        self.needs_print_u64 = false;
        self.needs_print_i64 = false;
        self.needs_print_f64 = false;
        self.cur_fn_used_abs_addr = false;

        self.emit_full_ssa_with_simd(&full_ssa, memo_idx, &simd_loops)?;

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
            jit_str_patches: self.jit_str_patches[jit_str_start..]
                .iter()
                .map(|(w, b)| (*w - f_off, b.clone()))
                .collect(),
            jit_rt_patches: self.jit_rt_patches[jit_rt_start..]
                .iter()
                .map(|(w, c)| (*w - f_off, c.clone()))
                .collect(),
            needs_print_u64: fn_needs_u64,
            needs_print_i64: fn_needs_i64,
            needs_print_f64: fn_needs_f64,
            simd_loops: (self.simd_loops_vectorized - simd_start) as u32,
            regalloc_reused: (self.regalloc_reused_regs - reg_start) as u32,
            spills_avoided: (self.stack_spills_avoided - spill_start) as u32,
            ssa_direct: true,
            ssa_loops_unrolled: 0,
            ssa_spills_used: 0,
            ssa_f64_ops: (self.ssa_f64_ops - f64_start) as u32,
        };
        if extra_workers.is_empty() && self.fn_addr_patches.len() == fn_addr_start {
            let has_jit_relocs =
                !cached.jit_str_patches.is_empty() || !cached.jit_rt_patches.is_empty();
            if !self.cur_fn_used_abs_addr && (use_fn_cache || (self.jit_mode && has_jit_relocs)) {
                let mode = if has_jit_relocs {
                    Mode::Jit
                } else {
                    cache_mode
                };
                self.new_cache_entries.push((*key, mode, cached));
            } else if self.jit_mode && memo_idx.is_none() && !has_jit_relocs {
                self.new_cache_entries.push((*key, Mode::JitMem, cached));
            }
        }

        // Emit any outlined ParFor / Parallel / Spawn worker SsaFns
        for w in &extra_workers {
            self.fn_offsets.insert(w.name.clone(), self.words.len());
            self.emit_full_ssa_fn(w, None)?;
        }

        Ok(())
    }

    fn finalize_code(&mut self) -> Result<(), String> {
        for fault in super::integer::Fault::ALL {
            if !self
                .call_patches
                .iter()
                .any(|(_, name)| name == fault.label())
            {
                continue;
            }
            self.fn_offsets
                .insert(fault.label().into(), self.words.len());
            if self.jit_mode {
                super::codegen_ssa_arm64::jit_fault_stub(&mut self.words, fault);
            } else if self.obj_mode {
                self.emit_imm64(fault as u64);
                self.emit_ext_rt_call("axiom_integer_fault")?;
            } else {
                self.emit_write_literal(fault.message());
                self.emit_imm64(101);
                self.emit(0xd280_0030);
                self.emit(0xd400_1001);
            }
        }
        if self.needs_print_u64 {
            self.emit_print_int_helper("__axiom_print_u64", false);
        }
        if self.needs_print_i64 {
            self.emit_print_int_helper("__axiom_print_i64", true);
        }
        if self.needs_print_f64 {
            self.emit_print_f64_helper();
        }

        let base_off: usize = if self.jit_mode { 0 } else { 1024 };
        let mut pool_map: HashMap<Vec<u8>, usize> = HashMap::new();
        let patches = std::mem::take(&mut self.str_patches);
        if self.obj_mode {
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
                let delta_bytes = (word_pos as i64 - adr_idx as i64) * 4;
                if !(-(1 << 20)..(1 << 20)).contains(&delta_bytes) {
                    return Err("fast object string literal exceeded +/-1MiB ADR range".into());
                }
                let immlo = (delta_bytes as u32) & 3;
                let immhi = ((delta_bytes as u32) >> 2) & 0x7ffff;
                self.words[adr_idx] = 0x1000_0000 | (immlo << 29) | (immhi << 5) | 1; // ADR X1, #delta
                self.words[adr_idx + 1] = 0xd503_201f; // NOP
            }
        } else {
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
                let (adrp, add) = checked_enc_adrp_add(1, base_off, adr_idx, word_pos)?;
                self.words[adr_idx] = adrp;
                self.words[adr_idx + 1] = add;
            }
        }

        for (site, callee) in &self.call_patches {
            let &tgt = self
                .fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved function `{}`", callee))?;
            self.words[*site] = checked_enc_bl(*site, tgt)?;
        }

        for (site, callee) in &self.fn_addr_patches {
            let &tgt = self
                .fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved handler function `{}`", callee))?;
            if self.obj_mode {
                let delta_bytes = (tgt as i64 - *site as i64) * 4;
                if !(-(1 << 20)..(1 << 20)).contains(&delta_bytes) {
                    return Err("fast object fn_addr exceeded +/-1MiB ADR range".into());
                }
                let immlo = (delta_bytes as u32) & 3;
                let immhi = ((delta_bytes as u32) >> 2) & 0x7ffff;
                self.words[*site] = 0x1000_0000 | (immlo << 29) | (immhi << 5); // ADR X0, #delta
                self.words[*site + 1] = 0xd503_201f; // NOP
            } else {
                let (adrp, add) = checked_enc_adrp_add(0, base_off, *site, tgt)?;
                self.words[*site] = adrp;
                self.words[*site + 1] = add;
            }
        }
        Ok(())
    }

    fn emit_obj_entry_stub(&mut self, main_kind: ValKind, is_unit: bool) {
        // C entry `_main(int argc, char** argv)`:
        //   STP X29, X30, [SP, #-16]!; MOV X29, SP
        //   BL _axiom_io_set_args
        //   BL main
        //   BL _axiom_print_ret_{u64,i64,f64} (unless unit)
        //   MOV W0, #0; LDP X29, X30, [SP], #16; RET
        self.emit(0xa9bf_7bfd);
        self.emit(0x9100_03fd);
        let io_site = self.emit(0x9400_0000);
        self.obj_ext_calls
            .push((io_site, "_axiom_io_set_args".into()));
        let main_site = self.emit(0);
        self.call_patches.push((main_site, "main".into()));
        if !is_unit {
            let helper = match main_kind {
                ValKind::Signed => "_axiom_print_ret_i64",
                ValKind::Float => {
                    self.emit(enc_fmov_d_from_x(0, 0));
                    "_axiom_print_ret_f64"
                }
                _ => "_axiom_print_ret_u64",
            };
            let pr_site = self.emit(0x9400_0000);
            self.obj_ext_calls.push((pr_site, helper.into()));
        }
        self.emit(0x5280_0000); // MOV W0, #0
        self.emit(0xa8c1_7bfd); // LDP X29, X30, [SP], #16
        self.emit(0xd65f_03c0); // RET
    }

    pub(super) fn emit_ext_rt_call(&mut self, sym: &str) -> Result<(), String> {
        if self.obj_mode {
            let site = self.emit(0x9400_0000); // BL #0 (ARM64_RELOC_BRANCH26)
            self.obj_ext_calls.push((site, format!("_{sym}")));
            return Ok(());
        }
        let (addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym)
            .ok_or_else(|| format!("missing ARM64 JIT runtime symbol `{sym}`"))?;
        let rt_site = self.words.len();
        for w in full_ssa::encode_imm64_fixed4(16, addr) {
            self.emit(w);
        }
        self.jit_rt_patches.push((rt_site, sym.to_string()));
        self.emit(0xd63f_0200); // BLR X16
        Ok(())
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
    crate::stdlib::prune_unused_stdlib_fns(&mut m);
    let mut opt_stats = optimize_module_for_codegen(&mut m);
    let inlined_calls = opt_stats.ssa_fns_inlined;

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
    emitter.emit_functions(&m)?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    let code_end_words = emitter.words.len();
    let macho = emitter.package_macho()?;
    let fn_pc_ranges = compute_arm64_macho_pc_ranges(&emitter.fn_offsets, code_end_words);
    // Unlink any existing Mach-O before writing so macOS AMFI never serves a stale vnode csblob.
    let _ = fs::remove_file(out_bin);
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
        fn_pc_ranges,
    })
}

/// Compile ANY full-runtime Axiom module (`Vec`, `Map`, `SoA`, `spawn`, `Time`, `Http`, `Json`)
/// directly to a relocatable ARM64 Mach-O `.o` (ZERO LLVM!) and link against cached `libaxiom_rt.a`.
pub fn compile_to_arm64_fast_linked(
    module: &Module,
    proven_fns: &BTreeSet<String>,
    out_bin: &Path,
) -> Result<Arm64FastBuildResult, String> {
    let t0 = Instant::now();
    let mut m = module.clone();
    let _mono_stats = specialize_module(&mut m);
    crate::stdlib::prune_unused_stdlib_fns(&mut m);
    let mut opt_stats = optimize_module_for_codegen(&mut m);
    let inlined_calls = opt_stats.ssa_fns_inlined;

    let mut emitter = Arm64Emitter::new(&m)?;
    emitter.obj_mode = true;
    emitter.proven_fns = proven_fns.clone();

    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`--fast` backend requires a `fn main()` entry point".to_string())?;
    let main_kind = ValKind::from_type(&main_fn.ret_ty);
    let is_unit = main_fn.ret_ty == TypeExpr::Unit;

    emitter.emit_obj_entry_stub(main_kind, is_unit);
    emitter.emit_functions(&m)?;
    if emitter.memo_fn_count > 0 {
        return Err("`@memo` in `--fast` linked mode requires default LLVM build".into());
    }
    emitter.finalize_code()?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    let needs_metal = emitter.obj_ext_calls.iter().any(|(_, s)| {
        let bare = s.trim_start_matches('_');
        bare.starts_with("axiom_gpu_")
            || bare.starts_with("axiom_tensor_")
            || bare.starts_with("axiom_gguf_")
            || bare.starts_with("axiom_kv_")
    });
    let obj = crate::backend::native_obj::emit_arm64_macho_object(
        &emitter.words,
        "_main",
        &emitter.obj_ext_calls,
    );
    crate::backend::native_obj::link_native_object_with_runtime_opts(&obj, out_bin, needs_metal)?;
    let bin_len = fs::metadata(out_bin)
        .map(|md| md.len() as usize)
        .unwrap_or(obj.len());
    let fn_pc_ranges = compute_arm64_macho_pc_ranges(&emitter.fn_offsets, emitter.words.len());

    Ok(Arm64FastBuildResult {
        bin_path: out_bin.to_path_buf(),
        insn_count: emitter.words.len(),
        macho_bytes: bin_len,
        compile_us: t0.elapsed().as_micros(),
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
        fn_pc_ranges,
    })
}

fn compute_arm64_macho_pc_ranges(
    fn_offsets: &HashMap<String, usize>,
    code_end_words: usize,
) -> Vec<(String, u64, u64)> {
    // Matches `macho.rs`: text_vmaddr = 0x1_0000_0000, code_off = 1024 (0x400).
    const TEXT_BASE: u64 = 0x1_0000_0400;
    let mut ordered: Vec<(&String, usize)> = fn_offsets.iter().map(|(k, &v)| (k, v)).collect();
    ordered.sort_by_key(|(_, off)| *off);
    let mut out = Vec::with_capacity(ordered.len());
    for (idx, (name, start_w)) in ordered.iter().enumerate() {
        let end_w = ordered
            .get(idx + 1)
            .map(|(_, next_w)| *next_w)
            .unwrap_or(code_end_words)
            .max(*start_w + 1);
        if !name.starts_with("__axiom_print_") {
            out.push((
                (*name).clone(),
                TEXT_BASE + (*start_w as u64) * 4,
                TEXT_BASE + (end_w as u64) * 4,
            ));
        }
    }
    out
}

pub(crate) struct SingleArm64JitFn {
    pub words: Vec<u32>,
    pub call_patches: Vec<(usize, String)>,
    pub loops_unrolled: usize,
    pub pinned_strings: Vec<std::ffi::CString>,
}

fn relocate_arm64_jit_patches(
    words: &mut [u32],
    jit_str_patches: &[(usize, Vec<u8>)],
    jit_rt_patches: &[(usize, String)],
    pinned_strings: &mut Vec<std::ffi::CString>,
) -> Option<()> {
    for (site, raw) in jit_str_patches {
        if *site + 4 > words.len() {
            return None;
        }
        let cs = std::ffi::CString::new(raw.as_slice()).ok()?;
        let ptr = cs.as_ptr() as usize as u64;
        words[*site..*site + 4].copy_from_slice(&full_ssa::encode_imm64_fixed4(0, ptr));
        pinned_strings.push(cs);
    }
    for (site, callee) in jit_rt_patches {
        if *site + 4 > words.len() {
            return None;
        }
        let (addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)?;
        words[*site..*site + 4].copy_from_slice(&full_ssa::encode_imm64_fixed4(16, addr));
    }
    Some(())
}

/// Compile one function in isolation for in-process `IncrementalJitEngine` caching & parallel
/// builds. Checks the warm disk `fn_cache` first (including relocatable Full-SSA JIT functions
/// with `ConstStr` and runtime calls), then tries SSA-Direct and Full-SSA, persisting cacheable
/// entries back to disk on miss.
pub(crate) fn compile_single_fn_arm64_jit(
    module: &Module,
    lowering: &SsaLowering,
    f: &FnDef,
    key: &Digest,
) -> Result<Option<SingleArm64JitFn>, String> {
    if f.memo {
        return Ok(None);
    }
    if let Some(mut hit) = fn_cache::lookup(key, true) {
        if hit.adrp_patches.is_empty()
            && hit.str_patches.is_empty()
            && !hit.needs_print_u64
            && !hit.needs_print_i64
            && !hit.needs_print_f64
        {
            let mut pinned_strings = Vec::new();
            if relocate_arm64_jit_patches(
                &mut hit.words,
                &hit.jit_str_patches,
                &hit.jit_rt_patches,
                &mut pinned_strings,
            )
            .is_some()
            {
                return Ok(Some(SingleArm64JitFn {
                    words: hit.words,
                    call_patches: hit.call_patches,
                    loops_unrolled: hit.ssa_loops_unrolled as usize,
                    pinned_strings,
                }));
            }
        }
    }
    if let Some(ssa_fn) = lowering.for_codegen(f) {
        if let Some(c) = crate::codegen_ssa_arm64::emit_ssa_fn_arm64(&ssa_fn) {
            let entry = CachedFnCode {
                words: c.words.clone(),
                call_patches: c.call_patches.clone(),
                adrp_patches: Vec::new(),
                str_patches: Vec::new(),
                jit_str_patches: Vec::new(),
                jit_rt_patches: Vec::new(),
                needs_print_u64: false,
                needs_print_i64: false,
                needs_print_f64: false,
                simd_loops: 0,
                regalloc_reused: c.reused_regs as u32,
                spills_avoided: c.spills_avoided as u32,
                ssa_direct: true,
                ssa_loops_unrolled: c.loops_unrolled as u32,
                ssa_spills_used: c.spills_used as u32,
                ssa_f64_ops: c.f64_ops as u32,
            };
            fn_cache::store(&[(*key, Mode::Jit, entry)]);
            return Ok(Some(SingleArm64JitFn {
                words: c.words,
                call_patches: c.call_patches,
                loops_unrolled: c.loops_unrolled,
                pinned_strings: Vec::new(),
            }));
        }
    }
    let mut par_counter = 0usize;
    let (full_ssa, extra_workers) = lowering.lower_full(f, false, &mut par_counter)?;
    if !extra_workers.is_empty() {
        return Ok(None);
    }
    let mut emitter = Arm64Emitter::new(module)?;
    emitter.jit_mode = true;
    emitter.emit_full_ssa_fn(&full_ssa, None)?;
    if !emitter.adrp_patches.is_empty()
        || !emitter.str_patches.is_empty()
        || !emitter.fn_addr_patches.is_empty()
        || emitter.needs_print_u64
        || emitter.needs_print_i64
        || emitter.needs_print_f64
    {
        return Ok(None);
    }
    if !emitter.cur_fn_used_abs_addr {
        let entry = CachedFnCode {
            words: emitter.words.clone(),
            call_patches: emitter.call_patches.clone(),
            adrp_patches: Vec::new(),
            str_patches: Vec::new(),
            jit_str_patches: emitter.jit_str_patches.clone(),
            jit_rt_patches: emitter.jit_rt_patches.clone(),
            needs_print_u64: false,
            needs_print_i64: false,
            needs_print_f64: false,
            simd_loops: emitter.simd_loops_vectorized as u32,
            regalloc_reused: emitter.regalloc_reused_regs as u32,
            spills_avoided: emitter.stack_spills_avoided as u32,
            ssa_direct: true,
            ssa_loops_unrolled: emitter.ssa_loops_unrolled as u32,
            ssa_spills_used: 0,
            ssa_f64_ops: emitter.ssa_f64_ops as u32,
        };
        fn_cache::store(&[(*key, Mode::Jit, entry)]);
    }
    Ok(Some(SingleArm64JitFn {
        words: emitter.words,
        call_patches: emitter.call_patches,
        loops_unrolled: emitter.ssa_loops_unrolled,
        pinned_strings: emitter.pinned_strings,
    }))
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
    compile_to_arm64_jit_words_with_proofs(module, &BTreeSet::new())
}

/// Proof-Guided ARM64 JIT compiler: functions in `proven_fns` have Z3-proven bounds & overflow
/// checks elided across SSA-Direct, Full-SSA, and NEON SIMD loops.
pub fn compile_to_arm64_jit_words_with_proofs(
    module: &Module,
    proven_fns: &BTreeSet<String>,
) -> Result<Arm64JitCompiled, String> {
    compile_arm64_jit_entry(Cow::Borrowed(module), "main", proven_fns)
}

fn compile_arm64_jit_entry(
    module: Cow<'_, Module>,
    entry: &str,
    proven_fns: &BTreeSet<String>,
) -> Result<Arm64JitCompiled, String> {
    let t0 = Instant::now();
    let mut m = module.into_owned();
    let _mono_stats = specialize_module(&mut m);
    crate::stdlib::prune_unused_stdlib_fns(&mut m);
    let mut opt_stats = optimize_module_for_codegen(&mut m);
    let inlined_calls = opt_stats.ssa_fns_inlined;

    let mut emitter = Arm64Emitter::new(&m)?;
    emitter.jit_mode = true;
    emitter.proven_fns = proven_fns.clone();
    let main_kind_tag = super::jit_entry_kind(&m, entry)?;

    emitter.emit_jit_entry_stub(entry);
    emitter.emit_functions(&m)?;
    emitter.finalize_code()?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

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
    jit_run_arm64_with_proofs(module, &BTreeSet::new())
}

/// Proof-Guided in-process Apple Silicon `MAP_JIT` execution with Z3-proven bounds & overflow elision.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn jit_run_arm64_with_proofs(
    module: &Module,
    proven_fns: &BTreeSet<String>,
) -> Result<Arm64JitResult, String> {
    jit_run_arm64_entry(Cow::Borrowed(module), "main", proven_fns)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn jit_run_arm64_entry(
    module: Cow<'_, Module>,
    entry: &str,
    proven_fns: &BTreeSet<String>,
) -> Result<Arm64JitResult, String> {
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
    let mut compiled = compile_arm64_jit_entry(module, entry, proven_fns)?;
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

    let raw_ret;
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
        raw_ret = crate::backend::jit_rt::checked_entry(entry);
        exec_ns = t_exec.elapsed().as_nanos();

        if !data_ptr.is_null() {
            munmap(data_ptr, data_map_sz);
        }
        munmap(code_ptr, code_map_sz);
    }

    let raw_ret = raw_ret?;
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
    jit_run_arm64_with_proofs(module, &BTreeSet::new())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub fn jit_run_arm64_with_proofs(
    module: &Module,
    proven_fns: &BTreeSet<String>,
) -> Result<Arm64JitResult, String> {
    let _compiled = compile_to_arm64_jit_words_with_proofs(module, proven_fns)?;
    Err(
        "in-process ARM64 MAP_JIT execution requires Apple Silicon macOS (aarch64-apple-darwin)"
            .into(),
    )
}

#[cfg(test)]
mod encoder_tests {
    use super::*;

    #[test]
    fn arm64_checked_branch_and_adrp_encoders_enforce_limits() {
        // CBZ ±1MB (±2^18 instructions) boundary
        let max_pos = (1usize << 18) - 1;
        let max_neg = 1usize << 18;
        assert!(checked_enc_cbz(0, 0, max_pos).is_ok());
        assert!(checked_enc_cbz(0, max_neg, 0).is_ok());
        assert!(checked_enc_cbz(0, 0, max_neg).is_err());
        assert!(checked_enc_cbz(0, max_neg + 1, 0).is_err());

        // B / BL ±128MB (±2^25 instructions) boundary
        let b_max_pos = (1usize << 25) - 1;
        let b_max_neg = 1usize << 25;
        assert!(checked_enc_b(0, b_max_pos).is_ok());
        assert!(checked_enc_b(b_max_neg, 0).is_ok());
        assert!(checked_enc_b(0, b_max_neg).is_err());
        assert!(checked_enc_bl(0, b_max_pos).is_ok());
        assert!(checked_enc_bl(0, b_max_neg).is_err());

        // ADRP+ADD ±4GB (±2^20 4KB pages) for both JIT (base_off=0) and Mach-O (base_off=1024)
        for base_off in [0usize, 1024usize] {
            let site_w = 10usize;
            let target_w = 276_349usize; // >1MB away, well within ±4GB
            let (adrp, add) = checked_enc_adrp_add(0, base_off, site_w, target_w).unwrap();
            let pc = (base_off + site_w * 4) as i64;
            let expected_target = (base_off + target_w * 4) as i64;
            let immlo = ((adrp >> 29) & 3) as i64;
            let immhi = ((adrp >> 5) & 0x7ffff) as i64;
            let mut imm = (immhi << 2) | immlo;
            if (imm & (1 << 20)) != 0 {
                imm |= !0x1fffffi64;
            }
            let page_base = (pc & !0xfff) + (imm << 12);
            let page_off = ((add >> 10) & 0xfff) as i64;
            assert_eq!(page_base + page_off, expected_target);
        }
        // Out-of-range >4GB page delta must fail cleanly
        let over_4gb_words = (1usize << 30) + 1024;
        assert!(checked_enc_adrp_add(0, 0, 0, over_4gb_words).is_err());
    }
}
