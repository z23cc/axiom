//! Ultra-Fast Stage-0 Direct Native ARM64 (AArch64) Mach-O Executable Backend (`axiom build --fast`).
//!
//! Compiles Axiom modules directly to standalone signed Apple Silicon ARM64 Mach-O executables
//! in **< 1 millisecond** with **ZERO `clang`, ZERO `ld`, ZERO `codesign`, ZERO LLVM**!
//!
//! Pipeline:
//!   1. Zero-Cost Monomorphization (`mono::specialize_module`: generics `fn<T>` + algebraic `effect`/`handle`)
//!   2. E-Graph + Z3 Closed-Form Loop Synthesis (`egraph::optimize_module`: bitwise strength reduction + O(1) loops)
//!   3. Direct AArch64 Machine Code Emission:
//!      - Callee-saved hardware register allocation (`X19..X26` for locals 0..7, FP-relative spill for >=8)
//!      - Register-Direct Compare-Branch Fusion (`CMP X_rn, #imm/X_rm` + `B.cond`, zero `CSET`/`CBZ`)
//!      - Register-Direct arithmetic (`ADD/SUB/MUL/SDIV/UDIV/AND/ORR/EOR/LSL/LSR`) & single-insn `+=`/`-=`
//!      - Tail-Call Elimination (TCO) for self-recursive tail calls
//!      - Hardware L1 `@memo` cache in zero-fill `__DATA` segment (2048 entries x 32 bytes = 64 KB/fn)
//!      - Non-linear `enum` / `typestate` variant tags & `match` lowering
//!   4. Standalone 64-bit Mach-O Packaging + Pure-Rust FIPS 180-4 SHA-256 `LC_CODE_SIGNATURE`

use crate::ast::*;
use crate::egraph::{optimize_module, OptStats};
use crate::mono::specialize_module;
use crate::sha256::sha256_bytes;
use std::collections::HashMap;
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
}

// ============================================================================
// AArch64 Condition Codes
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

// ============================================================================
// AArch64 Instruction Encoders (verified via `llvm-mc -show-encoding -triple=arm64`)
// ============================================================================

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
// Slot Collector (Lexical Pre-Pass so Prologue Knows Exact Register Count)
// ============================================================================

fn count_slots_in_expr(e: &Expr) -> usize {
    match e {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_slots_in_expr(cond)
                + count_slots_in_block(then_blk)
                + count_slots_in_block(else_blk)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            1 + count_slots_in_expr(scrutinee)
                + arms
                    .iter()
                    .map(|a| {
                        let bind_slot =
                            matches!(&a.pattern, Pattern::Variant { bind: Some(_), .. }) as usize;
                        bind_slot + count_slots_in_expr(&a.body)
                    })
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => count_slots_in_expr(lhs) + count_slots_in_expr(rhs),
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            count_slots_in_expr(expr)
        }
        Expr::Call { args, .. } => args.iter().map(|a| count_slots_in_expr(&a.expr)).sum(),
        _ => 0,
    }
}

fn count_slots_in_block(blk: &Block) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => n += 1 + count_slots_in_expr(value),
            Stmt::Assign { value, .. } => n += count_slots_in_expr(value),
            Stmt::Return { value: Some(v), .. } => n += count_slots_in_expr(v),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_slots_in_expr(cond)
                    + count_slots_in_block(then_blk)
                    + else_blk.as_ref().map_or(0, count_slots_in_block);
            }
            Stmt::While { cond, body, .. } => {
                n += count_slots_in_expr(cond) + count_slots_in_block(body);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                n += 2
                    + count_slots_in_expr(start)
                    + count_slots_in_expr(end)
                    + count_slots_in_block(body);
            }
            Stmt::ExprStmt { expr, .. } => n += count_slots_in_expr(expr),
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_slots_in_expr(t);
    }
    n
}

// ============================================================================
// Direct ARM64 Compiler Context
// ============================================================================

struct Arm64Emitter {
    words: Vec<u32>,
    fn_offsets: HashMap<String, usize>,
    fn_ret_signed: HashMap<String, bool>,
    fn_param_counts: HashMap<String, usize>,
    variant_tags: HashMap<(String, String), i64>,
    call_patches: Vec<(usize, String)>,
    adrp_patches: Vec<(usize, usize)>, // (word_idx, memo_idx)
    memo_fn_count: usize,

    // Per-function state
    cur_fn_name: String,
    cur_fn_body_start: usize,
    cur_fn_reg_cnt: usize,
    cur_fn_has_spill: bool,
    cur_fn_free_temp_reg: Option<u32>,
    temp_reg_in_use: bool,
    cur_fn_default_signed: bool,
    cur_fn_memo_idx: Option<usize>,
    scopes: Vec<HashMap<String, (usize, bool)>>, // name -> (slot, is_signed)
    next_slot: usize,
}

impl Arm64Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        let mut fn_ret_signed = HashMap::new();
        let mut fn_param_counts = HashMap::new();
        let mut variant_tags = HashMap::new();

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
                Item::Typestate(ts) => {
                    for (idx, v) in ts.variants.iter().enumerate() {
                        if !v.fields.is_empty() {
                            return Err(format!(
                                "`--fast` direct ARM64 backend only supports fieldless enum/typestate variants (`{}::{}` has payload fields) — use default `axiom build`",
                                ts.name, v.name
                            ));
                        }
                        variant_tags.insert((ts.name.clone(), v.name.clone()), idx as i64);
                    }
                }
                Item::Fn(f) => {
                    if !f.type_params.is_empty() {
                        continue; // generic template; specialized instances exist
                    }
                    fn_ret_signed.insert(f.name.clone(), matches!(f.ret_ty, TypeExpr::I64));
                    fn_param_counts.insert(f.name.clone(), f.params.len());
                }
                _ => {}
            }
        }

        Ok(Self {
            words: Vec::with_capacity(512),
            fn_offsets: HashMap::new(),
            fn_ret_signed,
            fn_param_counts,
            variant_tags,
            call_patches: Vec::new(),
            adrp_patches: Vec::new(),
            memo_fn_count: 0,
            cur_fn_name: String::new(),
            cur_fn_body_start: 0,
            cur_fn_reg_cnt: 0,
            cur_fn_has_spill: false,
            cur_fn_free_temp_reg: None,
            temp_reg_in_use: false,
            cur_fn_default_signed: true,
            cur_fn_memo_idx: None,
            scopes: Vec::new(),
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

    fn lookup_var(&self, name: &str) -> Option<(usize, bool)> {
        for scope in self.scopes.iter().rev() {
            if let Some(&info) = scope.get(name) {
                return Some(info);
            }
        }
        None
    }

    fn alloc_slot(&mut self, name: Option<&str>, signed: bool) -> usize {
        let slot = self.next_slot;
        self.next_slot += 1;
        if let Some(n) = name {
            if let Some(top) = self.scopes.last_mut() {
                top.insert(n.to_string(), (slot, signed));
            }
        }
        slot
    }

    fn emit_load_slot(&mut self, slot: usize) {
        if slot < 8 {
            self.emit(enc_mov_reg(0, 19 + slot as u32));
        } else {
            let off = ((slot - 7) * 8) as u32;
            self.emit(enc_sub_imm(9, 29, off)); // SUB X9, X29, #off
            self.emit(0xf940_0120); // LDR X0, [X9]
        }
    }

    fn emit_store_slot(&mut self, slot: usize, src_reg: u32) {
        if slot < 8 {
            self.emit(enc_mov_reg(19 + slot as u32, src_reg));
        } else {
            let off = ((slot - 7) * 8) as u32;
            self.emit(enc_sub_imm(9, 29, off)); // SUB X9, X29, #off
            self.emit(0xf900_0120 | (src_reg & 31)); // STR X_src, [X9]
        }
    }

    fn expr_is_signed(&self, e: &Expr) -> bool {
        match e {
            Expr::Var(name, _) => self
                .lookup_var(name)
                .map(|(_, s)| s)
                .unwrap_or(self.cur_fn_default_signed),
            Expr::Call { callee, .. } => self
                .fn_ret_signed
                .get(callee)
                .copied()
                .unwrap_or(self.cur_fn_default_signed),
            Expr::Unary {
                op: UnaryOp::Neg, ..
            } => true,
            Expr::IntLit(v, _) => {
                if *v < 0 {
                    true
                } else {
                    self.cur_fn_default_signed
                }
            }
            Expr::Binary { lhs, rhs, .. } => self.expr_is_signed(lhs) || self.expr_is_signed(rhs),
            _ => self.cur_fn_default_signed,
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
            // Store (valid=1, key=X19, val=X0) into 2048-entry L1 hardware cache in __DATA!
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
        if let Expr::Var(name, _) = e {
            if let Some((slot, _)) = self.lookup_var(name) {
                if slot < 8 {
                    return Some(19 + slot as u32);
                }
            }
        }
        None
    }

    fn imm12_for_expr(e: &Expr) -> Option<u32> {
        if let Expr::IntLit(v, _) = e {
            if (0..4096).contains(v) {
                return Some(*v as u32);
            }
        }
        None
    }

    /// Emits Register-Direct Compare-Branch Fusion for `if`/`while` conditions.
    /// Returns `(branch_patch_idx, cond_code_opt)`:
    ///   - `Some(cond)` => patch with `enc_b_cond(idx, target, cond)`
    ///   - `None`       => patch with `enc_cbz(0, idx, target)`
    fn emit_branch_if_false(&mut self, cond: &Expr) -> Result<(usize, Option<u32>), String> {
        if let Expr::Binary { op, lhs, rhs, .. } = cond {
            if matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            ) {
                let signed = self.expr_is_signed(lhs) || self.expr_is_signed(rhs);
                let false_cond = cmp_cond_false(*op, signed);

                // Fast path 1: reg-to-imm12 (`CMP X_rn, #imm`)
                if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                    self.emit(enc_cmp_imm(rn, imm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                // Fast path 2: reg-to-reg (`CMP X_rn, X_rm`)
                if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                    self.emit(enc_cmp_reg(rn, rm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                // Fast path 3: expr-to-imm12 (`eval lhs; CMP X0, #imm`)
                if let Some(imm) = Self::imm12_for_expr(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_imm(0, imm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                // Fast path 4: expr-to-reg (`eval lhs; CMP X0, X_rm`)
                if let Some(rm) = self.reg_for_var(rhs) {
                    self.emit_expr(lhs)?;
                    self.emit(enc_cmp_reg(0, rm));
                    let jpos = self.emit(0);
                    return Ok((jpos, Some(false_cond)));
                }
                // General comparison: eval lhs, push, eval rhs, pop lhs->X1, CMP X1, X0
                self.emit_expr(lhs)?;
                self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                self.emit_expr(rhs)?;
                self.emit(0xf841_07e1); // LDR X1, [SP], #16
                self.emit(enc_cmp_reg(1, 0));
                let jpos = self.emit(0);
                return Ok((jpos, Some(false_cond)));
            }
        }
        // Fallback: evaluate boolean expression into X0, CBZ X0, target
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

    fn emit_binop_regs(&mut self, op: BinOp, rn: u32, rm: u32, signed: bool) {
        match op {
            BinOp::Add => {
                self.emit(enc_add_reg(0, rn, rm));
            }
            BinOp::Sub => {
                self.emit(enc_sub_reg(0, rn, rm));
            }
            BinOp::Mul => {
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

    fn emit_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::IntLit(v, _) => {
                self.emit_imm64(*v as u64);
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
            Expr::Var(name, _) => {
                let (slot, _) = self
                    .lookup_var(name)
                    .ok_or_else(|| format!("undefined variable `{}` in --fast ARM64 backend", name))?;
                self.emit_load_slot(slot);
                Ok(())
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                if !fields.is_empty() {
                    return Err(format!(
                        "`--fast` backend does not support payload variant `{}::{}` — use default `axiom build`",
                        typestate, variant
                    ));
                }
                let tag = self
                    .variant_tags
                    .get(&(typestate.clone(), variant.clone()))
                    .copied()
                    .ok_or_else(|| format!("unknown variant `{}::{}`", typestate, variant))?;
                self.emit_imm64(tag as u64);
                Ok(())
            }
            Expr::Unary { op, expr, .. } => {
                self.emit_expr(expr)?;
                match op {
                    UnaryOp::Neg => {
                        self.emit(enc_neg_reg(0, 0));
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
                // Short-circuit logical && and ||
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

                let signed = self.expr_is_signed(lhs) || self.expr_is_signed(rhs);

                // 1. Register-direct LHS + imm12 RHS (ONE instruction for `n - 1`, `n + 1`, etc.!)
                if let (Some(rn), Some(imm)) = (self.reg_for_var(lhs), Self::imm12_for_expr(rhs)) {
                    match op {
                        BinOp::Add => {
                            self.emit(enc_add_imm(0, rn, imm));
                            return Ok(());
                        }
                        BinOp::Sub => {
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

                // 2. Register-direct LHS + Register-direct RHS (ZERO stack push/pop, ZERO mov!)
                if let (Some(rn), Some(rm)) = (self.reg_for_var(lhs), self.reg_for_var(rhs)) {
                    self.emit_binop_regs(*op, rn, rm, signed);
                    return Ok(());
                }

                // 3. Expr LHS + imm12 RHS
                if let Some(imm) = Self::imm12_for_expr(rhs) {
                    match op {
                        BinOp::Add => {
                            self.emit_expr(lhs)?;
                            self.emit(enc_add_imm(0, 0, imm));
                            return Ok(());
                        }
                        BinOp::Sub => {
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
            Expr::Call { callee, args, .. } => {
                if !self.fn_param_counts.contains_key(callee) {
                    return Err(format!(
                        "`--fast` backend cannot call unknown/builtin fn `{}` — use default `axiom build`",
                        callee
                    ));
                }
                if args.len() > 8 {
                    return Err(format!(
                        "`--fast` backend supports up to 8 arguments (call to `{}` has {})",
                        callee,
                        args.len()
                    ));
                }
                if args.len() == 1 {
                    self.emit_expr(&args[0].expr)?;
                } else if args.len() > 1 {
                    for a in args {
                        self.emit_expr(&a.expr)?;
                        self.emit(0xf81f_0fe0); // STR X0, [SP, #-16]!
                    }
                    for ri in (0..args.len()).rev() {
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
            Expr::Match { scrutinee, arms, .. } => {
                let scrut_signed = self.expr_is_signed(scrutinee);
                let scrut_slot = self.alloc_slot(None, scrut_signed);
                self.emit_expr(scrutinee)?;
                self.emit_store_slot(scrut_slot, 0);

                let mut end_jumps = Vec::new();
                for arm in arms {
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            self.emit_expr(&arm.body)?;
                            let j = self.emit(0);
                            end_jumps.push(j);
                            break;
                        }
                        Pattern::Int(v) => {
                            let j_next = self.emit_compare_slot_eq(scrut_slot, *v as u64);
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                        }
                        Pattern::Bool(b) => {
                            let j_next =
                                self.emit_compare_slot_eq(scrut_slot, if *b { 1 } else { 0 });
                            self.emit_expr(&arm.body)?;
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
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
                            let j_next = self.emit_compare_slot_eq(scrut_slot, tag as u64);
                            self.scopes.push(HashMap::new());
                            if let Some(bname) = bind {
                                let bslot = self.alloc_slot(Some(bname), scrut_signed);
                                self.emit_load_slot(scrut_slot);
                                self.emit_store_slot(bslot, 0);
                            }
                            self.emit_expr(&arm.body)?;
                            self.scopes.pop();
                            let j_end = self.emit(0);
                            end_jumps.push(j_end);
                            let next_pos = self.words.len();
                            self.words[j_next] = enc_b_cond(j_next, next_pos, COND_NE);
                        }
                    }
                }
                let end_pos = self.words.len();
                for j in end_jumps {
                    self.words[j] = enc_b(j, end_pos);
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
        // Never TCO a @memo function so return value is always saved to L1 cache!
        if self.cur_fn_memo_idx.is_some() {
            return Ok(false);
        }
        if let Expr::Call { callee, args, .. } = expr {
            if callee == &self.cur_fn_name && args.len() <= 8 {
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

    fn emit_block_stmts(&mut self, blk: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        for stmt in &blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let signed = match ty {
                        Some(TypeExpr::I64) => true,
                        Some(TypeExpr::U64) | Some(TypeExpr::Bool) => false,
                        _ => self.expr_is_signed(value),
                    };
                    self.emit_expr(value)?;
                    let slot = self.alloc_slot(Some(name), signed);
                    self.emit_store_slot(slot, 0);
                }
                Stmt::Assign {
                    target, op, value, ..
                } => {
                    let LValue::Var(name, _) = target else {
                        return Err("`--fast` backend only supports local variable assignment — use default `axiom build`".into());
                    };
                    let (slot, _) = self
                        .lookup_var(name)
                        .ok_or_else(|| format!("assignment to undefined variable `{}`", name))?;
                    match op {
                        AssignOp::Assign => {
                            self.emit_expr(value)?;
                            self.emit_store_slot(slot, 0);
                        }
                        AssignOp::AddAssign | AssignOp::SubAssign => {
                            let is_add = *op == AssignOp::AddAssign;
                            if slot < 8 {
                                let rd = 19 + slot as u32;
                                if let Some(imm) = Self::imm12_for_expr(value) {
                                    // Single-instruction `i += 1` in register X19..X26!
                                    self.emit(if is_add {
                                        enc_add_imm(rd, rd, imm)
                                    } else {
                                        enc_sub_imm(rd, rd, imm)
                                    });
                                } else if let Some(rm) = self.reg_for_var(value) {
                                    // Single-instruction `acc += i` directly between registers!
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
                }
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        if !self.try_emit_tail_call(v)? {
                            self.emit_expr(v)?;
                            self.emit_return_epilogue();
                        }
                    } else {
                        self.emit_imm64(0);
                        self.emit_return_epilogue();
                    }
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
                } => {
                    let signed = self.expr_is_signed(start) || self.expr_is_signed(end);
                    self.scopes.push(HashMap::new());
                    let var_slot = self.alloc_slot(Some(var), signed);
                    let end_slot = self.alloc_slot(None, signed);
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
                    self.scopes.pop();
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
        self.scopes.pop();
        Ok(())
    }

    fn emit_block_value(&mut self, blk: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        // Keep the scope alive through the tail expression!
        let mut inner = blk.clone();
        let tail = inner.tail.take();
        for stmt in &inner.stmts {
            let single = Block {
                stmts: vec![stmt.clone()],
                tail: None,
                span: blk.span,
            };
            // Inline `Let` into the current scope so tail can see it!
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                let signed = match ty {
                    Some(TypeExpr::I64) => true,
                    Some(TypeExpr::U64) | Some(TypeExpr::Bool) => false,
                    _ => self.expr_is_signed(value),
                };
                self.emit_expr(value)?;
                let slot = self.alloc_slot(Some(name), signed);
                self.emit_store_slot(slot, 0);
            } else {
                self.emit_block_stmts(&single)?;
            }
        }
        if let Some(t) = tail {
            self.emit_expr(&t)?;
        } else {
            self.emit_imm64(0);
        }
        self.scopes.pop();
        Ok(())
    }

    fn emit_start_stub(&mut self, main_signed: bool) {
        let start_call = self.emit(0);
        self.call_patches.push((start_call, "main".to_string()));
        self.emit(enc_mov_reg(19, 0)); // MOV X19, X0
        self.emit(0xd100_83ff); // SUB SP, SP, #32
        self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
        let adr_idx = self.emit(0); // ADR X1, banner (patched below)
        let banner_bytes = b"[Axiom ARM64 Fast] ";
        self.emit(0xd280_0002 | ((banner_bytes.len() as u32) << 5)); // MOVZ X2, #19
        self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
        self.emit(0xd400_1001); // SVC #0x80

        self.emit(0x9100_83f7); // ADD X23, SP, #32
        self.emit(enc_mov_reg(24, 23)); // MOV X24, X23
        self.emit(0xd280_0156); // MOVZ X22, #10 ('\n')
        self.emit(0x381f_fef6); // STRB W22, [X23, #-1]!

        if main_signed {
            self.emit(enc_mov_reg(25, 19)); // MOV X25, X19 (preserve sign bit)
            self.emit(0xb6f8_0053); // TBZ X19, #63, +8 (skip NEG)
            self.emit(enc_neg_reg(19, 19)); // NEG X19, X19
        }

        self.emit(0xd280_0154); // MOVZ X20, #10
        let digit_loop = self.words.len();
        self.emit(enc_udiv(21, 19, 20)); // UDIV X21, X19, X20
        self.emit(enc_msub(22, 21, 20, 19)); // MSUB X22, X21, X20, X19
        self.emit(enc_add_imm(22, 22, 48)); // ADD X22, X22, #48
        self.emit(0x381f_fef6); // STRB W22, [X23, #-1]!
        self.emit(enc_mov_reg(19, 21)); // MOV X19, X21
        let cbnz_idx = self.words.len();
        self.emit(enc_cbnz(19, cbnz_idx, digit_loop));

        if main_signed {
            self.emit(0xb6f8_0079); // TBZ X25, #63, +12 (skip '-')
            self.emit(0x5280_05b6); // MOVZ W22, #45 ('-')
            self.emit(0x381f_fef6); // STRB W22, [X23, #-1]!
        }

        self.emit(0xd280_0020); // MOVZ X0, #1 (stdout)
        self.emit(enc_mov_reg(1, 23)); // MOV X1, X23
        self.emit(enc_sub_reg(2, 24, 23)); // SUB X2, X24, X23
        self.emit(0xd280_0090); // MOVZ X16, #4 (SYS_write)
        self.emit(0xd400_1001); // SVC #0x80
        self.emit(0xd280_0000); // MOVZ X0, #0
        self.emit(0xd280_0030); // MOVZ X16, #1 (SYS_exit)
        self.emit(0xd400_1001); // SVC #0x80

        // Embedded 4-byte-aligned ASCII banner right after `_start`
        let banner_idx = self.words.len();
        self.words[adr_idx] = enc_adr(1, ((banner_idx - adr_idx) * 4) as isize);
        for chunk in banner_bytes.chunks(4) {
            let mut b = [0u8; 4];
            for (i, &ch) in chunk.iter().enumerate() {
                b[i] = ch;
            }
            self.emit(u32::from_le_bytes(b));
        }
    }

    fn emit_function(&mut self, f: &FnDef) -> Result<(), String> {
        if f.params.len() > 8 {
            return Err(format!(
                "`--fast` backend supports up to 8 params (`{}` has {})",
                f.name,
                f.params.len()
            ));
        }
        let f_off = self.words.len();
        self.fn_offsets.insert(f.name.clone(), f_off);

        let max_slot = f.params.len() + count_slots_in_block(&f.body);
        let reg_cnt = max_slot.min(8);
        let memo_idx = if f.memo && f.params.len() == 1 {
            let idx = self.memo_fn_count;
            self.memo_fn_count += 1;
            Some(idx)
        } else {
            None
        };

        self.cur_fn_name = f.name.clone();
        self.cur_fn_reg_cnt = reg_cnt;
        self.cur_fn_has_spill = max_slot > 8;
        // When max_slot is odd and < 8, the upper register of the last saved STP pair is completely free!
        self.cur_fn_free_temp_reg = if max_slot < 8 && (max_slot % 2 == 1) {
            Some(19 + max_slot as u32)
        } else {
            None
        };
        self.temp_reg_in_use = false;
        self.cur_fn_memo_idx = memo_idx;
        self.cur_fn_default_signed = matches!(f.ret_ty, TypeExpr::I64)
            || f.params.iter().any(|p| matches!(p.ty, TypeExpr::I64));
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        self.next_slot = 0;

        // Prologue: save FP/LR + only the needed X19..X26 pairs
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

        for (pi, p) in f.params.iter().enumerate() {
            let signed = matches!(p.ty, TypeExpr::I64);
            let slot = self.alloc_slot(Some(&p.name), signed);
            self.emit_store_slot(slot, pi as u32);
        }

        // Hardware L1 @memo cache lookup on entry!
        if let Some(midx) = memo_idx {
            let adrp_idx = self.emit(0);
            self.adrp_patches.push((adrp_idx, midx));
            self.emit(0x9240_2a6a); // AND X10, X19, #0x7ff
            self.emit(0xd37b_e94a); // LSL X10, X10, #5
            self.emit(0x8b0a_0129); // ADD X9, X9, X10
            self.emit(0xf940_012b); // LDR X11, [X9] (valid)
            let j_miss1 = self.emit(0);
            self.emit(0xf940_052b); // LDR X11, [X9, #8] (key)
            self.emit(enc_cmp_reg(11, 19)); // CMP X11, X19
            let j_miss2 = self.emit(0);
            self.emit(0xf940_0920); // LDR X0, [X9, #16] (cached value)
            self.emit_raw_epilogue(); // Fast cache HIT return!
            let miss_pos = self.words.len();
            self.words[j_miss1] = enc_cbz(11, j_miss1, miss_pos);
            self.words[j_miss2] = enc_b_cond(j_miss2, miss_pos, COND_NE);
        }

        self.cur_fn_body_start = self.words.len();

        // Emit body stmts in the parameter scope so `let` bindings stay visible to `tail`!
        for stmt in &f.body.stmts {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                let signed = match ty {
                    Some(TypeExpr::I64) => true,
                    Some(TypeExpr::U64) | Some(TypeExpr::Bool) => false,
                    _ => self.expr_is_signed(value),
                };
                self.emit_expr(value)?;
                let slot = self.alloc_slot(Some(name), signed);
                self.emit_store_slot(slot, 0);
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

        Ok(())
    }

    fn package_macho(&mut self) -> Result<Vec<u8>, String> {
        // Patch all BL calls
        for (site, callee) in &self.call_patches {
            let &tgt = self
                .fn_offsets
                .get(callee)
                .ok_or_else(|| format!("unresolved function `{}`", callee))?;
            self.words[*site] = enc_bl(*site, tgt);
        }

        let code_bytes = (self.words.len() * 4) as u64;
        let code_off: u64 = 1024;
        let text_vmaddr: u64 = 0x1_0000_0000;
        let page_sz: u64 = 16384;
        let code_limit = (code_off + code_bytes).div_ceil(page_sz) * page_sz;
        let has_data = self.memo_fn_count > 0;
        let data_vmaddr = text_vmaddr + code_limit;
        let data_vmsize = (self.memo_fn_count as u64) * 65536;

        // Patch all ADRP instructions for @memo caches now that `data_vmaddr` is finalized!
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
        put_u32le(&mut buf, 0xfeed_facf); // MH_MAGIC_64
        put_u32le(&mut buf, 0x0100_000c); // CPU_TYPE_ARM64
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 2); // MH_EXECUTE
        put_u32le(&mut buf, ncmds);
        put_u32le(&mut buf, sizeofcmds);
        put_u32le(&mut buf, 0x0020_0085); // MH_NOUNDEFS | MH_DYLDLINK | MH_TWOLEVEL | MH_PIE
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
        put_u32le(&mut buf, 5); // r-x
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
        put_u32le(&mut buf, 0x8000_0400); // S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);
        put_u32le(&mut buf, 0);

        // 3b. Optional zero-fill LC_SEGMENT_64 __DATA + __bss for @memo L1 caches (152 bytes, 0 bytes on disk!)
        if has_data {
            put_u32le(&mut buf, 25);
            put_u32le(&mut buf, 152);
            put_padded(&mut buf, b"__DATA", 16);
            put_u64le(&mut buf, data_vmaddr);
            put_u64le(&mut buf, data_vmsize);
            put_u64le(&mut buf, code_limit);
            put_u64le(&mut buf, 0); // filesize = 0 (pure zerofill!)
            put_u32le(&mut buf, 3); // rw-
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
            put_u32le(&mut buf, 1); // S_ZEROFILL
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
        put_u32le(&mut buf, 1); // r--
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

        // Pad to `code_off`
        buf.resize(code_off as usize, 0);

        // Emit raw AArch64 words
        for &w in &self.words {
            put_u32le(&mut buf, w);
        }

        // Pad to `code_limit`
        buf.resize(code_limit as usize, 0);

        // Compute pure-Rust FIPS 180-4 SHA-256 page hashes and append LC_CODE_SIGNATURE!
        let mut hashes = Vec::with_capacity((n_slots as usize) * 32);
        for s in 0..n_slots {
            let off = (s as usize) * 4096;
            let end = (off + 4096).min(code_limit as usize);
            hashes.extend_from_slice(&sha256_bytes(&buf[off..end]));
        }

        // SuperBlob (CSMAGIC_EMBEDDED_SIGNATURE)
        put_u32be(&mut buf, 0xfade_0cc0);
        put_u32be(&mut buf, super_len);
        put_u32be(&mut buf, 1);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, 20);

        // CodeDirectory v0x20400 (CS_ADHOC | CS_LINKER_SIGNED)
        put_u32be(&mut buf, 0xfade_0c02);
        put_u32be(&mut buf, cd_len);
        put_u32be(&mut buf, 0x0002_0400);
        put_u32be(&mut buf, 0x0002_0002);
        put_u32be(&mut buf, hash_off);
        put_u32be(&mut buf, ident_off);
        put_u32be(&mut buf, 0);
        put_u32be(&mut buf, n_slots as u32);
        put_u32be(&mut buf, code_limit as u32);
        buf.push(32); // hashSize (SHA-256)
        buf.push(2); // hashType (CS_HASHTYPE_SHA256)
        buf.push(0); // platform
        buf.push(12); // pageSize (2^12 = 4096)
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

    let mut emitter = Arm64Emitter::new(&m)?;

    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`--fast` backend requires a `fn main()` entry point".to_string())?;
    let main_signed = matches!(main_fn.ret_ty, TypeExpr::I64);

    emitter.emit_start_stub(main_signed);

    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f)?;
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
    })
}
