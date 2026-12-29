//! Ultra-Fast Direct Linux x86_64 (AMD64) ELF64 & Zero-Disk `mmap` JIT Backend.
//!
//! Compiles Axiom modules directly from unified Middle-End SSA IR (`SsaFn`) into standalone
//! 64-bit Linux x86_64 ELF64 executables (`--target x86_64-fast`) AND in-process `mmap(RWX)` JIT
//! machine code (`--jit`) with **ZERO LLVM, ZERO `gcc`, ZERO `ld`, ZERO `libc`, ZERO AST fallback**!

use crate::ast::*;
use crate::backend::layout::NativeTypeLayout;
use crate::codegen_arm64::Arm64JitResult;
use crate::egraph::{optimize_module_for_codegen, OptStats};
use crate::mono::specialize_module;
use crate::opt::ssa::{
    detect_ssa_simd_loops, BasicBlock, BlockId, SsaFn, SsaInst, SsaLowering, SsaOp, SsaSimdKind,
    SsaSimdLoop, SsaType, Terminator, ValueId,
};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct X86FastBuildResult {
    pub bin_path: PathBuf,
    pub code_bytes: usize,
    pub elf_bytes: usize,
    pub compile_us: u128,
    pub opt_stats: OptStats,
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
    /// Exact ELF64 virtual PC spans `(fn_name, pc_start, pc_end)` for `AXDBG01` debug maps.
    pub fn_pc_ranges: Vec<(String, u64, u64)>,
}

#[derive(Debug)]
pub struct X86JitCompiled {
    pub bytes: Vec<u8>,
    pub pinned_strings: Vec<std::ffi::CString>,
    pub pinned_memo_tables: Vec<Box<[u64]>>,
    pub memo_fn_count: usize,
    pub main_kind_tag: u8, // 0=u64, 1=i64, 2=f64, 3=bool
    pub compile_us: u128,
    pub opt_stats: OptStats,
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

struct X86FullSsaLayout {
    val_types: HashMap<ValueId, SsaType>,
    val_words: HashMap<ValueId, usize>,
    /// Byte distance BELOW RBP where word 0 of `ValueId` lives: `[RBP - off + k*8]`.
    val_offs: HashMap<ValueId, usize>,
    /// Byte distance BELOW RBP where word 0 of `Alloca` storage lives.
    alloca_offs: HashMap<ValueId, usize>,
    const_strs: HashMap<ValueId, String>,
    memo_key_off: Option<usize>,
    simd_scratch_off: Option<usize>,
    frame_bytes: usize,
}

fn ssa_is_self_recursive(ssa: &SsaFn) -> bool {
    ssa.blocks.iter().any(|bb| {
        bb.insts
            .iter()
            .any(|i| matches!(&i.op, SsaOp::Call { callee, .. } if callee == &ssa.name))
    })
}

struct X86Emitter {
    code: Vec<u8>,
    fn_offsets: HashMap<String, usize>,
    layout: NativeTypeLayout,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>,
    str_patches: Vec<(usize, Vec<u8>)>,
    needs_print_u64: bool,
    needs_print_i64: bool,
    jit_mode: bool,
    pinned_strings: Vec<std::ffi::CString>,
    pinned_memo_tables: Vec<Box<[u64]>>,
    memo_fn_count: usize,
    simd_loops_vectorized: usize,
    regalloc_reused_regs: usize,
    stack_spills_avoided: usize,
    ssa_direct_fns: usize,
    ssa_loops_unrolled: usize,
    ssa_spills_used: usize,
    ssa_f64_ops: usize,
    par_counter: usize,
    reg_cache: crate::backend::layout::FullSsaRegCache,
    ssa_opt_stats: OptStats,
}

impl X86Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        for item in &m.items {
            if let Item::Table(t) = item {
                return Err(format!(
                    "`x86_64-fast` backend does not support SoA table `{}` yet — use `axiom build`",
                    t.name
                ));
            }
        }
        let layout = NativeTypeLayout::from_module(m, "x86_64-fast")?;

        Ok(Self {
            code: Vec::with_capacity(2048),
            fn_offsets: HashMap::new(),
            layout,
            call_patches: Vec::new(),
            fn_addr_patches: Vec::new(),
            str_patches: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            jit_mode: false,
            pinned_strings: Vec::new(),
            pinned_memo_tables: Vec::new(),
            memo_fn_count: 0,
            simd_loops_vectorized: 0,
            regalloc_reused_regs: 0,
            stack_spills_avoided: 0,
            ssa_direct_fns: 0,
            ssa_loops_unrolled: 0,
            ssa_spills_used: 0,
            ssa_f64_ops: 0,
            par_counter: 0,
            reg_cache: crate::backend::layout::FullSsaRegCache::new(&[3, 12, 13, 14, 15]),
            ssa_opt_stats: OptStats::default(),
        })
    }

    #[inline]
    fn emit(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    #[inline]
    fn emit_u32(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn emit_i32(&mut self, v: i32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn emit_u64(&mut self, v: u64) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    fn patch_rel32(&mut self, rel32_pos: usize, target: usize) {
        let next_ip = rel32_pos + 4;
        let delta = (target as isize - next_ip as isize) as i32;
        self.code[rel32_pos..rel32_pos + 4].copy_from_slice(&delta.to_le_bytes());
    }

    fn emit_imm64_rax(&mut self, val: u64) {
        if val == 0 {
            self.emit(&[0x31, 0xc0]); // XOR EAX, EAX
        } else if val <= u32::MAX as u64 {
            self.emit(&[0xb8]); // MOV EAX, imm32
            self.emit_u32(val as u32);
        } else {
            self.emit(&[0x48, 0xb8]); // MOV RAX, imm64
            self.emit_u64(val);
        }
    }

    fn emit_jmp_placeholder(&mut self) -> usize {
        self.emit(&[0xe9]);
        let pos = self.code.len();
        self.emit_i32(0);
        pos
    }

    fn emit_je_zero_placeholder(&mut self) -> usize {
        self.emit(&[0x48, 0x85, 0xc0]); // TEST RAX, RAX
        self.emit(&[0x0f, 0x84]); // JE rel32
        let pos = self.code.len();
        self.emit_i32(0);
        pos
    }

    fn ssa_type_word_width(&self, ty: &SsaType) -> usize {
        self.layout.ssa_type_word_width(ty)
    }

    fn type_expr_word_width(&self, ty: &TypeExpr) -> usize {
        self.layout.type_expr_word_width(ty)
    }

    /// Exact unsigned `u64` (in RAX) -> IEEE-754 `f64` (in XMM0); clobbers RAX, RDX.
    fn emit_u64_rax_to_xmm0(&mut self) {
        self.emit(&[
            0x48, 0x85, 0xc0, // TEST RAX, RAX
            0x78, 0x07, // JS high
            0xf2, 0x48, 0x0f, 0x2a, 0xc0, // CVTSI2SD XMM0, RAX
            0xeb, 0x15, // JMP done
            0x48, 0x89, 0xc2, // MOV RDX, RAX
            0x48, 0xd1, 0xe8, // SHR RAX, 1
            0x83, 0xe2, 0x01, // AND EDX, 1
            0x48, 0x09, 0xd0, // OR RAX, RDX
            0xf2, 0x48, 0x0f, 0x2a, 0xc0, // CVTSI2SD XMM0, RAX
            0xf2, 0x0f, 0x58, 0xc0, // ADDSD XMM0, XMM0
        ]);
    }

    /// Exact unsigned `u64` (in RCX) -> IEEE-754 `f64` (in XMM1); clobbers RCX, RDX.
    fn emit_u64_rcx_to_xmm1(&mut self) {
        self.emit(&[
            0x48, 0x85, 0xc9, // TEST RCX, RCX
            0x78, 0x07, // JS high
            0xf2, 0x48, 0x0f, 0x2a, 0xc9, // CVTSI2SD XMM1, RCX
            0xeb, 0x15, // JMP done
            0x48, 0x89, 0xca, // MOV RDX, RCX
            0x48, 0xd1, 0xe9, // SHR RCX, 1
            0x83, 0xe2, 0x01, // AND EDX, 1
            0x48, 0x09, 0xd1, // OR RCX, RDX
            0xf2, 0x48, 0x0f, 0x2a, 0xc9, // CVTSI2SD XMM1, RCX
            0xf2, 0x0f, 0x58, 0xc9, // ADDSD XMM1, XMM1
        ]);
    }

    /// Exact IEEE-754 `f64` (in XMM0) -> unsigned `u64` (in RAX); clobbers RDX, XMM0, XMM1.
    fn emit_xmm0_to_u64_rax(&mut self) {
        self.emit(&[
            0x48, 0xba, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xe0,
            0x43, // MOVABS RDX, 2^63 (f64)
            0x66, 0x48, 0x0f, 0x6e, 0xca, // MOVQ XMM1, RDX
            0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
            0x73, 0x07, // JAE high
            0xf2, 0x48, 0x0f, 0x2c, 0xc0, // CVTTSD2SI RAX, XMM0
            0xeb, 0x16, // JMP done
            0xf2, 0x0f, 0x5c, 0xc1, // SUBSD XMM0, XMM1
            0xf2, 0x48, 0x0f, 0x2c, 0xc0, // CVTTSD2SI RAX, XMM0
            0x48, 0xba, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, // MOVABS RDX, 1<<63
            0x48, 0x31, 0xd0, // XOR RAX, RDX
        ]);
    }

    fn build_full_ssa_layout(
        &mut self,
        ssa: &SsaFn,
        has_memo: bool,
        has_simd: bool,
    ) -> X86FullSsaLayout {
        let mut val_types: HashMap<ValueId, SsaType> = HashMap::new();
        let mut val_words: HashMap<ValueId, usize> = HashMap::new();
        let mut val_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut alloca_offs: HashMap<ValueId, usize> = HashMap::new();
        let mut const_strs: HashMap<ValueId, String> = HashMap::new();
        let mut frame_bytes = 40usize; // RBX, R12..R15 saved at [RBP - 8..-40]

        let memo_key_off = if has_memo {
            frame_bytes += 8;
            Some(frame_bytes)
        } else {
            None
        };
        let simd_scratch_off = if has_simd {
            frame_bytes += 8;
            Some(frame_bytes)
        } else {
            None
        };

        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            val_types.insert(*pid, pty.clone());
            val_words.insert(*pid, w);
            if w > 0 {
                frame_bytes += w * 8;
                val_offs.insert(*pid, frame_bytes);
            }
        }

        for bb in &ssa.blocks {
            for phi in &bb.phis {
                if let std::collections::hash_map::Entry::Vacant(e) = val_types.entry(phi.id) {
                    let w = self.ssa_type_word_width(&phi.ty).max(1);
                    e.insert(phi.ty.clone());
                    val_words.insert(phi.id, w);
                    frame_bytes += w * 8;
                    val_offs.insert(phi.id, frame_bytes);
                }
            }
            for inst in &bb.insts {
                if let SsaOp::ConstStr(ref s) = inst.op {
                    const_strs.insert(inst.id, s.clone());
                }
                if let SsaOp::Alloca(ref aty) = inst.op {
                    let aw = self.type_expr_word_width(aty).max(1);
                    frame_bytes += aw * 8;
                    alloca_offs.insert(inst.id, frame_bytes);
                }
                if let std::collections::hash_map::Entry::Vacant(e) = val_types.entry(inst.id) {
                    let w = self.ssa_type_word_width(&inst.ty);
                    e.insert(inst.ty.clone());
                    val_words.insert(inst.id, w);
                    if w > 1 {
                        frame_bytes += w * 8;
                        val_offs.insert(inst.id, frame_bytes);
                    }
                }
            }
        }

        let slot_stats = crate::backend::layout::assign_full_ssa_1word_slots(
            ssa,
            &val_words,
            &mut val_offs,
            &mut frame_bytes,
        );
        self.stack_spills_avoided += slot_stats.slots_reused + slot_stats.dead_slots_elided;

        frame_bytes = frame_bytes.div_ceil(16) * 16;
        X86FullSsaLayout {
            val_types,
            val_words,
            val_offs,
            alloca_offs,
            const_strs,
            memo_key_off,
            simd_scratch_off,
            frame_bytes,
        }
    }

    // Compact `[RBP - neg_off]` encoding: 4-byte disp8 when `neg_off <= 128`, else 7-byte disp32.
    #[inline]
    fn emit_rbp_disp(&mut self, rex: u8, opcode: u8, modrm_disp32: u8, neg_off: usize) {
        if neg_off <= 128 {
            self.emit(&[
                rex,
                opcode,
                modrm_disp32 - 0x40,
                (-(neg_off as i32)) as i8 as u8,
            ]);
        } else {
            self.emit(&[rex, opcode, modrm_disp32]);
            self.emit_i32(-(neg_off as i32));
        }
    }

    // Frame load/store helpers: `[RBP - neg_off]`
    fn emit_load_rbp_neg_rax(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x8b, 0x85, neg_off);
    }

    fn emit_load_rbp_neg_rcx(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x8b, 0x8d, neg_off);
    }

    fn emit_load_rbp_neg_r11(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x4c, 0x8b, 0x9d, neg_off);
    }

    fn emit_store_rbp_neg_rax(&mut self, neg_off: usize) {
        self.emit_rbp_disp(0x48, 0x89, 0x85, neg_off);
    }

    fn emit_load_rbp_neg_argreg(&mut self, neg_off: usize, idx: usize) {
        // SysV AMD64 arg regs: 0=RDI, 1=RSI, 2=RDX, 3=RCX, 4=R8, 5=R9
        let (rex, modrm) = match idx {
            0 => (0x48, 0xbd),
            1 => (0x48, 0xb5),
            2 => (0x48, 0x95),
            3 => (0x48, 0x8d),
            4 => (0x4c, 0x85),
            5 => (0x4c, 0x8d),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x8b, modrm, neg_off);
    }

    /// Emit 64-bit register-to-register `MOV dst, src` (`reg_id` in `0..16`).
    #[inline]
    fn emit_mov_rr(&mut self, dst: u32, src: u32) {
        if dst == src {
            return;
        }
        let rex = 0x48 | (((dst >= 8) as u8) << 2) | ((src >= 8) as u8);
        let modrm = 0xc0 | (((dst & 7) as u8) << 3) | ((src & 7) as u8);
        self.emit(&[rex, 0x8b, modrm]);
    }

    fn emit_save_x86_callee_regs(&mut self) {
        self.emit(&[0x48, 0x89, 0x5d, 0xf8]); // MOV [RBP - 8], RBX
        self.emit(&[0x4c, 0x89, 0x65, 0xf0]); // MOV [RBP - 16], R12
        self.emit(&[0x4c, 0x89, 0x6d, 0xe8]); // MOV [RBP - 24], R13
        self.emit(&[0x4c, 0x89, 0x75, 0xe0]); // MOV [RBP - 32], R14
        self.emit(&[0x4c, 0x89, 0x7d, 0xd8]); // MOV [RBP - 40], R15
    }

    fn emit_restore_x86_callee_regs(&mut self) {
        self.emit(&[0x48, 0x8b, 0x5d, 0xf8]); // MOV RBX, [RBP - 8]
        self.emit(&[0x4c, 0x8b, 0x65, 0xf0]); // MOV R12, [RBP - 16]
        self.emit(&[0x4c, 0x8b, 0x6d, 0xe8]); // MOV R13, [RBP - 24]
        self.emit(&[0x4c, 0x8b, 0x75, 0xe0]); // MOV R14, [RBP - 32]
        self.emit(&[0x4c, 0x8b, 0x7d, 0xd8]); // MOV R15, [RBP - 40]
    }

    fn emit_store_rbp_neg_argreg(&mut self, neg_off: usize, idx: usize) {
        self.reg_cache.invalidate_off(neg_off);
        let (rex, modrm) = match idx {
            0 => (0x48, 0xbd),
            1 => (0x48, 0xb5),
            2 => (0x48, 0x95),
            3 => (0x48, 0x8d),
            4 => (0x4c, 0x85),
            5 => (0x4c, 0x8d),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x89, modrm, neg_off);
    }

    fn emit_load_rbp_neg_retreg(&mut self, neg_off: usize, idx: usize) {
        // Axiom x86_64 multi-word return regs: 0=RAX, 1=RDX, 2=RCX, 3=R8
        let (rex, modrm) = match idx {
            0 => (0x48, 0x85),
            1 => (0x48, 0x95),
            2 => (0x48, 0x8d),
            3 => (0x4c, 0x85),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x8b, modrm, neg_off);
    }

    fn emit_store_rbp_neg_retreg(&mut self, neg_off: usize, idx: usize) {
        self.reg_cache.invalidate_off(neg_off);
        let (rex, modrm) = match idx {
            0 => (0x48, 0x85),
            1 => (0x48, 0x95),
            2 => (0x48, 0x8d),
            3 => (0x4c, 0x85),
            _ => unreachable!(),
        };
        self.emit_rbp_disp(rex, 0x89, modrm, neg_off);
    }

    fn emit_load_val_word_rax(&mut self, layout: &X86FullSsaLayout, vid: ValueId, word: usize) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(0, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_rax(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 0);
            }
        } else {
            self.emit_imm64_rax(0);
        }
    }

    fn emit_load_val_word_rcx(&mut self, layout: &X86FullSsaLayout, vid: ValueId, word: usize) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(1, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_rcx(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 1);
            }
        } else {
            self.emit(&[0x31, 0xc9]); // XOR ECX, ECX
        }
    }

    fn emit_load_val_word_r11(&mut self, layout: &X86FullSsaLayout, vid: ValueId, word: usize) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            if let Some(cached) = self.reg_cache.lookup(vid, word) {
                self.emit_mov_rr(11, cached);
                return;
            }
            let neg_off = base - word * 8;
            self.emit_load_rbp_neg_r11(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 11);
            }
        } else {
            self.emit(&[0x45, 0x31, 0xdb]); // XOR R11D, R11D
        }
    }

    fn emit_store_val_word_rax(&mut self, layout: &X86FullSsaLayout, vid: ValueId, word: usize) {
        if let Some(&base) = layout.val_offs.get(&vid) {
            let neg_off = base - word * 8;
            self.emit_store_rbp_neg_rax(neg_off);
            if let Some(cache_reg) = self.reg_cache.insert(vid, word, neg_off) {
                self.emit_mov_rr(cache_reg, 0);
            }
        }
    }

    fn emit_epilogue(&mut self) {
        self.emit_restore_x86_callee_regs();
        self.emit(&[0x48, 0x89, 0xec, 0x5d, 0xc3]); // MOV RSP, RBP; POP RBP; RET
    }

    fn emit_full_ssa_return_epilogue(&mut self, layout: &X86FullSsaLayout, memo_ptr: Option<u64>) {
        if let (Some(table_ptr), Some(key_off)) = (memo_ptr, layout.memo_key_off) {
            self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX (save ret)
            self.emit_load_rbp_neg_rax(key_off); // RAX = key
            self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX (save key)
            self.emit(&[0x48, 0x25, 0xff, 0x07, 0x00, 0x00]); // AND RAX, 0x7ff
            self.emit(&[0x48, 0x8d, 0x04, 0x40]); // LEA RAX, [RAX + RAX*2]
            self.emit(&[0x48, 0xc1, 0xe0, 0x03]); // SHL RAX, 3
            self.emit(&[0x49, 0xba]); // MOV R10, imm64
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0xc7, 0x02, 0x01, 0x00, 0x00, 0x00]); // MOV QWORD [R10], 1
            self.emit(&[0x49, 0x89, 0x52, 0x08]); // MOV [R10 + 8], RDX
            self.emit(&[0x49, 0x89, 0x4a, 0x10]); // MOV [R10 + 16], RCX
            self.emit(&[0x48, 0x89, 0xc8]); // MOV RAX, RCX
        }
        self.emit_epilogue();
    }

    fn emit_write_literal(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.emit(&[0xb8, 0x01, 0x00, 0x00, 0x00]); // MOV EAX, 1 (SYS_write)
        self.emit(&[0xbf, 0x01, 0x00, 0x00, 0x00]); // MOV EDI, 1 (stdout)
        self.emit(&[0x48, 0x8d, 0x35]); // LEA RSI, [RIP + rel32]
        let p = self.code.len();
        self.emit_i32(0);
        self.str_patches.push((p, bytes.to_vec()));
        self.emit(&[0xba]); // MOV EDX, len
        self.emit_u32(bytes.len() as u32);
        self.emit(&[0x0f, 0x05]); // SYSCALL
    }

    fn emit_print_int_helper(&mut self, name: &str, signed: bool) {
        let off = self.code.len();
        self.fn_offsets.insert(name.to_string(), off);
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        self.emit(&[0x48, 0x83, 0xec, 0x20]);
        self.emit(&[0x4c, 0x8d, 0x44, 0x24, 0x20]);
        self.emit(&[0x4d, 0x89, 0xc1]);
        self.emit(&[0x48, 0x89, 0xf8]);
        self.emit(&[0x45, 0x31, 0xdb]);
        if signed {
            self.emit(&[0x48, 0x85, 0xc0]);
            self.emit(&[0x79, 0x09]);
            self.emit(&[0x41, 0xbb, 0x01, 0x00, 0x00, 0x00]);
            self.emit(&[0x48, 0xf7, 0xd8]);
        }
        self.emit(&[0x41, 0xba, 0x0a, 0x00, 0x00, 0x00]);
        let loop_top = self.code.len();
        self.emit(&[0x31, 0xd2]);
        self.emit(&[0x49, 0xf7, 0xf2]);
        self.emit(&[0x80, 0xc2, 0x30]);
        self.emit(&[0x49, 0xff, 0xc8]);
        self.emit(&[0x41, 0x88, 0x10]);
        self.emit(&[0x48, 0x85, 0xc0]);
        self.emit(&[0x0f, 0x85]);
        let jp = self.code.len();
        self.emit_i32(0);
        self.patch_rel32(jp, loop_top);

        if signed {
            self.emit(&[0x45, 0x85, 0xdb]);
            self.emit(&[0x74, 0x07]);
            self.emit(&[0x49, 0xff, 0xc8]);
            self.emit(&[0x41, 0xc6, 0x00, 0x2d]);
        }
        self.emit(&[0xb8, 0x01, 0x00, 0x00, 0x00]);
        self.emit(&[0xbf, 0x01, 0x00, 0x00, 0x00]);
        self.emit(&[0x4c, 0x89, 0xc6]);
        self.emit(&[0x4c, 0x89, 0xca]);
        self.emit(&[0x4c, 0x29, 0xc2]);
        self.emit(&[0x0f, 0x05]);
        self.emit(&[0x48, 0x89, 0xec, 0x5d, 0xc3]);
    }

    fn emit_start_stub(&mut self, main_kind: ValKind) {
        self.emit(&[0x48, 0x83, 0xe4, 0xf0]);
        self.emit(&[0xe8]);
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, "main".to_string()));
        self.emit(&[0x48, 0x89, 0xc3]);
        self.emit_write_literal(b"[Axiom x86_64 Fast] ");
        self.emit(&[0x48, 0x89, 0xdf]);
        let helper = if main_kind.is_signed() {
            self.needs_print_i64 = true;
            "__axiom_x64_print_i64"
        } else {
            self.needs_print_u64 = true;
            "__axiom_x64_print_u64"
        };
        self.emit(&[0xe8]);
        let hp = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((hp, helper.to_string()));
        self.emit_write_literal(b"\n");
        self.emit(&[0xb8, 0x3c, 0x00, 0x00, 0x00]);
        self.emit(&[0x31, 0xff]);
        self.emit(&[0x0f, 0x05]);
    }

    fn emit_jit_entry_stub(&mut self) {
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        self.emit(&[0xe8]);
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, "main".to_string()));
        self.emit(&[0x5d, 0xc3]);
    }

    // ========================================================================
    // Unified SSA Function Emission (Fast-Path 3-Op SSA + General Full-SSA)
    // ========================================================================

    fn emit_function(&mut self, f: &FnDef, lowering: &SsaLowering) -> Result<(), String> {
        let param_slots: usize = f
            .params
            .iter()
            .map(|p| {
                if p.mode == ParamMode::Mut {
                    1
                } else {
                    self.type_expr_word_width(&p.ty)
                }
            })
            .sum();
        if param_slots > 6 {
            return Err(format!(
                "`x86_64-fast` supports up to 6 flattened parameter registers (`{}` needs {})",
                f.name, param_slots
            ));
        }

        let off = self.code.len();
        self.fn_offsets.insert(f.name.clone(), off);

        // Fast-path BEFORE `lower_full`: skip full lowering completely on non-SIMD SSA-Direct fns!
        let mut tried_direct = false;
        if !f.memo
            && !crate::opt::ssa::simd::fn_has_direct_self_call(f)
            && !crate::opt::ssa::simd::fn_may_have_simd_loop(f)
        {
            tried_direct = true;
            if let Some(ssa_fn) = lowering.for_codegen(f) {
                self.ssa_opt_stats.record_ssa_fn_stats(&ssa_fn);
                if let Some(ssa_code) =
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_with_rt(
                        &ssa_fn,
                        self.jit_mode,
                    )
                {
                    self.code.extend_from_slice(&ssa_code.bytes);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((off + *rel, callee.clone()));
                    }
                    self.ssa_direct_fns += 1;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    return Ok(());
                }
            }
        }

        let (full_ssa, extra_workers) = lowering.lower_full(f, false, &mut self.par_counter)?;
        let has_simd = !detect_ssa_simd_loops(&full_ssa, self.jit_mode).is_empty();

        // Fast-path: 3-Operand Register-Allocated SSA x86_64 Codegen (4x Unroll + CMOV + Inline AxVec)
        if !tried_direct
            && !f.memo
            && !ssa_is_self_recursive(&full_ssa)
            && !has_simd
            && extra_workers.is_empty()
        {
            if let Some(ssa_fn) = lowering.for_codegen(f) {
                self.ssa_opt_stats.record_ssa_fn_stats(&ssa_fn);
                if let Some(ssa_code) =
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_with_rt(
                        &ssa_fn,
                        self.jit_mode,
                    )
                {
                    self.code.extend_from_slice(&ssa_code.bytes);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((off + *rel, callee.clone()));
                    }
                    self.ssa_direct_fns += 1;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    return Ok(());
                }
            }
        }

        // General Full-SSA x86_64 Emitter (handles 100% of remaining functions — ZERO AST fallback!)
        let ret_words = self.type_expr_word_width(&f.ret_ty);
        let memo_scalar = |t: &TypeExpr| {
            matches!(
                t,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
            )
        };
        let memo_ptr = if self.jit_mode
            && f.memo
            && f.params.len() == 1
            && f.params[0].mode == ParamMode::Read
            && memo_scalar(&f.params[0].ty)
            && memo_scalar(&f.ret_ty)
            && param_slots == 1
            && ret_words == 1
        {
            let table = vec![0u64; 2048 * 3].into_boxed_slice();
            let ptr = table.as_ptr() as usize as u64;
            self.pinned_memo_tables.push(table);
            self.memo_fn_count += 1;
            Some(ptr)
        } else {
            None
        };

        self.emit_full_ssa_fn(&full_ssa, memo_ptr)?;

        for w in &extra_workers {
            self.fn_offsets.insert(w.name.clone(), self.code.len());
            self.emit_full_ssa_fn(w, None)?;
        }
        Ok(())
    }

    fn emit_full_ssa_fn(&mut self, ssa: &SsaFn, memo_ptr: Option<u64>) -> Result<(), String> {
        let simd_loops = detect_ssa_simd_loops(ssa, self.jit_mode);
        let skip_blocks: BTreeSet<BlockId> = simd_loops.values().map(|s| s.body_bb).collect();
        let layout = self.build_full_ssa_layout(ssa, memo_ptr.is_some(), !simd_loops.is_empty());

        // Prologue: PUSH RBP; MOV RBP, RSP; SUB RSP, frame_bytes (16-byte aligned); save RBX, R12..R15
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        if layout.frame_bytes > 0 {
            self.emit(&[0x48, 0x81, 0xec]);
            self.emit_u32(layout.frame_bytes as u32);
        }
        self.emit_save_x86_callee_regs();
        let max_pins = if simd_loops.is_empty() { 2 } else { 0 };
        self.reg_cache
            .configure_function_pins(ssa, &layout.val_words, max_pins);
        let hits_before = self.reg_cache.hits;

        // Store flattened parameter registers (RDI, RSI, RDX, RCX, R8, R9) into parameter slots
        const X86_ARG_REGS: [u32; 6] = [7, 6, 2, 1, 8, 9];
        let param_store_start = self.code.len();
        self.reg_cache.clear();
        let mut arg_idx = 0usize;
        for (idx, (_, pty, pid)) in ssa.params.iter().enumerate() {
            let is_mut = ssa.param_modes.get(idx) == Some(&ParamMode::Mut);
            let w = if is_mut {
                1
            } else {
                self.ssa_type_word_width(pty)
            };
            if arg_idx + w > 6 {
                return Err(format!(
                    "`x86_64-fast` supports up to 6 flattened parameter registers (`{}`)",
                    ssa.name
                ));
            }
            if w > 0 {
                let base = layout.val_offs[pid];
                for k in 0..w {
                    self.emit_store_rbp_neg_argreg(base - k * 8, arg_idx);
                    if w == 1 && k == 0 {
                        if let Some(preg) = self.reg_cache.pin_on_def(*pid) {
                            self.emit_mov_rr(preg, X86_ARG_REGS[arg_idx]);
                        }
                    }
                    arg_idx += 1;
                }
            }
        }

        // @memo L1 direct-mapped cache lookup
        if let (Some(table_ptr), Some(key_off)) = (memo_ptr, layout.memo_key_off) {
            self.emit_store_rbp_neg_argreg(key_off, 0); // save RDI (param 0)
            self.emit(&[0x48, 0x89, 0xf8]); // MOV RAX, RDI
            self.emit(&[0x48, 0x25, 0xff, 0x07, 0x00, 0x00]); // AND RAX, 0x7ff
            self.emit(&[0x48, 0x8d, 0x04, 0x40]); // LEA RAX, [RAX + RAX*2]
            self.emit(&[0x48, 0xc1, 0xe0, 0x03]); // SHL RAX, 3
            self.emit(&[0x49, 0xba]); // MOV R10, imm64
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0x83, 0x3a, 0x00]); // CMP QWORD [R10], 0
            self.emit(&[0x0f, 0x84]); // JE miss
            let j_miss1 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x49, 0x39, 0x7a, 0x08]); // CMP [R10 + 8], RDI
            self.emit(&[0x0f, 0x85]); // JNE miss
            let j_miss2 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x49, 0x8b, 0x42, 0x10]); // MOV RAX, [R10 + 16]
            self.emit_epilogue();
            let miss_pos = self.code.len();
            self.patch_rel32(j_miss1, miss_pos);
            self.patch_rel32(j_miss2, miss_pos);
        }

        let mut block_starts: Vec<usize> = vec![0; ssa.blocks.len()];
        let mut branch_patches: Vec<(usize, BlockId)> = Vec::new();

        for bb in &ssa.blocks {
            block_starts[bb.id] = self.code.len();
            self.reg_cache.clear();
            if skip_blocks.contains(&bb.id) {
                continue;
            }

            if let Some(sl) = simd_loops.get(&bb.id) {
                self.emit_ssa_sse2_simd_loop(ssa, sl, &layout)?;
                let j_end = self.emit_jmp_placeholder();
                branch_patches.push((j_end, sl.end_bb));
                self.simd_loops_vectorized += 1;
                continue;
            }

            // Detect direct self-recursive tail call (TCO)
            let tco_call_args: Option<Vec<(ParamMode, ValueId)>> = if memo_ptr.is_none() {
                if let Terminator::Return(Some(rv)) = bb.term {
                    bb.insts.last().and_then(|last| match &last.op {
                        SsaOp::Call { callee, args, .. }
                            if last.id == rv
                                && callee == &ssa.name
                                && args.iter().all(|(m, _)| *m != ParamMode::Mut) =>
                        {
                            Some(args.clone())
                        }
                        _ => None,
                    })
                } else {
                    None
                }
            } else {
                None
            };

            let inst_count = if tco_call_args.is_some() {
                bb.insts.len() - 1
            } else {
                bb.insts.len()
            };
            for inst in &bb.insts[..inst_count] {
                self.emit_full_ssa_inst(inst, &layout)?;
            }

            if let Some(args) = tco_call_args {
                let mut reg_idx = 0usize;
                for (_, av) in &args {
                    let w = layout.val_words.get(av).copied().unwrap_or(0);
                    if w > 0 {
                        let base = layout.val_offs[av];
                        for k in 0..w {
                            self.emit_load_rbp_neg_argreg(base - k * 8, reg_idx);
                            reg_idx += 1;
                        }
                    }
                }
                let j_tco = self.emit_jmp_placeholder();
                self.patch_rel32(j_tco, param_store_start);
            } else {
                self.emit_full_ssa_term(bb, ssa, &layout, memo_ptr, &mut branch_patches)?;
            }
        }

        for (rel_pos, tgt_bb) in branch_patches {
            let tgt = block_starts[tgt_bb];
            self.patch_rel32(rel_pos, tgt);
        }

        self.regalloc_reused_regs += self.reg_cache.hits.saturating_sub(hits_before);
        self.ssa_direct_fns += 1;
        Ok(())
    }

    fn emit_phi_moves(
        &mut self,
        from_bb: BlockId,
        to_bb: BlockId,
        ssa: &SsaFn,
        layout: &X86FullSsaLayout,
    ) {
        let target = &ssa.blocks[to_bb];
        for phi in &target.phis {
            if let Some(&(_, in_val)) = phi.incoming.iter().find(|(b, _)| *b == from_bb) {
                let w = layout.val_words.get(&phi.id).copied().unwrap_or(1);
                for k in 0..w {
                    self.emit_load_val_word_rax(layout, in_val, k);
                    self.emit_store_val_word_rax(layout, phi.id, k);
                }
            }
        }
    }

    fn emit_full_ssa_term(
        &mut self,
        bb: &BasicBlock,
        ssa: &SsaFn,
        layout: &X86FullSsaLayout,
        memo_ptr: Option<u64>,
        branch_patches: &mut Vec<(usize, BlockId)>,
    ) -> Result<(), String> {
        match bb.term {
            Terminator::Jump(tgt) => {
                self.emit_phi_moves(bb.id, tgt, ssa, layout);
                let p = self.emit_jmp_placeholder();
                branch_patches.push((p, tgt));
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                let has_then_phi = !ssa.blocks[then_bb].phis.is_empty();
                let has_else_phi = !ssa.blocks[else_bb].phis.is_empty();
                self.emit_load_val_word_rax(layout, cond, 0);
                if !has_then_phi && !has_else_phi {
                    let j_else = self.emit_je_zero_placeholder();
                    branch_patches.push((j_else, else_bb));
                    let j_then = self.emit_jmp_placeholder();
                    branch_patches.push((j_then, then_bb));
                } else {
                    let j_to_else = self.emit_je_zero_placeholder();
                    let saved_cache = self.reg_cache.clone();
                    self.emit_phi_moves(bb.id, then_bb, ssa, layout);
                    let j_then = self.emit_jmp_placeholder();
                    branch_patches.push((j_then, then_bb));
                    let else_tramp = self.code.len();
                    self.patch_rel32(j_to_else, else_tramp);
                    self.reg_cache = saved_cache;
                    self.emit_phi_moves(bb.id, else_bb, ssa, layout);
                    let j_else = self.emit_jmp_placeholder();
                    branch_patches.push((j_else, else_bb));
                }
            }
            Terminator::Return(val) => {
                if let Some(rv) = val {
                    let w = self.ssa_type_word_width(&ssa.ret_ty);
                    if w > 4 {
                        return Err(format!(
                            "`x86_64-fast` supports returning up to 4 flattened fields (`{}` needs {})",
                            ssa.name, w
                        ));
                    }
                    if w == 0 {
                        self.emit_imm64_rax(0);
                    } else if let Some(&base) = layout.val_offs.get(&rv) {
                        for k in 0..w {
                            self.emit_load_rbp_neg_retreg(base - k * 8, k);
                        }
                    } else {
                        self.emit_imm64_rax(0);
                    }
                } else {
                    self.emit_imm64_rax(0);
                }
                self.emit_full_ssa_return_epilogue(layout, memo_ptr);
            }
            Terminator::Unreachable => {
                self.emit(&[0x0f, 0x0b]); // UD2
            }
        }
        Ok(())
    }

    fn emit_full_ssa_inst(
        &mut self,
        inst: &SsaInst,
        layout: &X86FullSsaLayout,
    ) -> Result<(), String> {
        match &inst.op {
            SsaOp::Param(_, _) | SsaOp::ParamPtr(_, _) | SsaOp::ConstUnit => {}
            SsaOp::ConstInt(v) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(*v as u64);
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstFloat(f) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(f.to_bits());
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstBool(b) => {
                if layout.val_offs.contains_key(&inst.id) {
                    self.emit_imm64_rax(u64::from(*b));
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::ConstStr(s) => {
                if self.jit_mode {
                    let cs = std::ffi::CString::new(s.as_str())
                        .map_err(|_| "string literal contains interior NUL byte".to_string())?;
                    let ptr = cs.as_ptr() as usize as u64;
                    self.pinned_strings.push(cs);
                    self.emit_imm64_rax(ptr);
                } else {
                    let mut raw = s.as_bytes().to_vec();
                    raw.push(0);
                    self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                    let p = self.code.len();
                    self.emit_i32(0);
                    self.str_patches.push((p, raw));
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::FnAddr(name) => {
                self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                let rel_pos = self.code.len();
                self.emit_i32(0);
                self.fn_addr_patches.push((rel_pos, name.clone()));
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Alloca(_) => {
                let aoff = layout.alloca_offs[&inst.id];
                self.emit(&[0x48, 0x8d, 0x85]); // LEA RAX, [RBP - aoff]
                self.emit_i32(-(aoff as i32));
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Load { ptr, ty } => {
                let w = self.type_expr_word_width(ty);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_rbp_neg_rax(aoff - k * 8);
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                } else {
                    self.emit_load_val_word_r11(layout, *ptr, 0);
                    for k in 0..w {
                        self.emit(&[0x49, 0x8b, 0x83]); // MOV RAX, [R11 + k*8]
                        self.emit_i32((k * 8) as i32);
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                }
            }
            SsaOp::Store { ptr, val } => {
                let w = layout.val_words.get(val).copied().unwrap_or(0);
                if let Some(&aoff) = layout.alloca_offs.get(ptr) {
                    for k in 0..w {
                        self.emit_load_val_word_rax(layout, *val, k);
                        self.emit_store_rbp_neg_rax(aoff - k * 8);
                    }
                } else {
                    self.emit_load_val_word_r11(layout, *ptr, 0);
                    for k in 0..w {
                        self.emit_load_val_word_rax(layout, *val, k);
                        self.emit(&[0x49, 0x89, 0x83]); // MOV [R11 + k*8], RAX
                        self.emit_i32((k * 8) as i32);
                    }
                }
            }
            SsaOp::FieldAddr {
                ptr,
                struct_name,
                field_idx,
                ..
            } => {
                let off_words = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .map(|(_, _, off, _)| *off)
                    .ok_or_else(|| {
                        format!("`x86_64-fast` unknown struct field {struct_name}[{field_idx}]")
                    })?;
                self.emit_load_val_word_rax(layout, *ptr, 0);
                let byte_off = (off_words * 8) as i32;
                if byte_off > 0 {
                    self.emit(&[0x48, 0x05]); // ADD RAX, imm32
                    self.emit_i32(byte_off);
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::StructInit { name, fields } => {
                let flayout = self
                    .layout
                    .struct_field_layouts
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("`x86_64-fast` unknown struct `{name}`"))?;
                for (fi, &fv) in fields.iter().enumerate() {
                    let (_, _, foff, fw) = flayout[fi];
                    for k in 0..fw {
                        self.emit_load_val_word_rax(layout, fv, k);
                        self.emit_store_val_word_rax(layout, inst.id, foff + k);
                    }
                }
            }
            SsaOp::FieldGet {
                base,
                struct_name,
                field_idx,
            } => {
                let (_, _, foff, fw) = self
                    .layout
                    .struct_field_layouts
                    .get(struct_name)
                    .and_then(|l| l.get(*field_idx))
                    .cloned()
                    .ok_or_else(|| {
                        format!("`x86_64-fast` unknown struct field {struct_name}[{field_idx}]")
                    })?;
                for k in 0..fw {
                    self.emit_load_val_word_rax(layout, *base, foff + k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::VariantInit {
                typestate,
                variant_idx,
                fields,
            } => {
                let total_w = self.layout.enum_widths.get(typestate).copied().unwrap_or(1);
                self.emit_imm64_rax(*variant_idx as u64);
                self.emit_store_val_word_rax(layout, inst.id, 0);
                let mut written = 1usize;
                if let Some(&pfv) = fields.first() {
                    let pw = self
                        .layout
                        .variant_payload_widths
                        .get(&(typestate.clone(), *variant_idx))
                        .copied()
                        .unwrap_or_else(|| layout.val_words.get(&pfv).copied().unwrap_or(1));
                    for k in 0..pw {
                        self.emit_load_val_word_rax(layout, pfv, k);
                        self.emit_store_val_word_rax(layout, inst.id, 1 + k);
                    }
                    written = 1 + pw;
                }
                if written < total_w {
                    self.emit_imm64_rax(0);
                    for k in written..total_w {
                        self.emit_store_val_word_rax(layout, inst.id, k);
                    }
                }
            }
            SsaOp::VariantTag { base, .. } => {
                self.emit_load_val_word_rax(layout, *base, 0);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::VariantField { base, field_ty, .. } => {
                let fw = self.type_expr_word_width(field_ty);
                for k in 0..fw {
                    self.emit_load_val_word_rax(layout, *base, 1 + k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::Copy(v) => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                for k in 0..w {
                    self.emit_load_val_word_rax(layout, *v, k);
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::IntToBool(v) => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::ByteToBool(v) => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit(&[0x84, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::BoxI64(v) | SsaOp::UnboxI64 { val: v, .. } => {
                self.emit_load_val_word_rax(layout, *v, 0);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Coerce { val, to_ty } => {
                let src_ty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                let src_w = layout.val_words.get(val).copied().unwrap_or(1);
                let dst_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                if dst_w == 0 {
                    return Ok(());
                }
                match (&src_ty, to_ty) {
                    (SsaType::I64, TypeExpr::F64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // CVTSI2SD XMM0, RAX
                        self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::U64 | SsaType::Bool, TypeExpr::F64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit_u64_rax_to_xmm0();
                        self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::F64, TypeExpr::I64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0]); // CVTTSD2SI RAX, XMM0
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (SsaType::F64, TypeExpr::U64) => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                        self.emit_xmm0_to_u64_rax();
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    (_, TypeExpr::Bool) if src_ty != SsaType::Bool => {
                        self.emit_load_val_word_rax(layout, *val, 0);
                        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                        self.emit_store_val_word_rax(layout, inst.id, 0);
                    }
                    _ => {
                        let copy_w = src_w.min(dst_w);
                        for k in 0..copy_w {
                            self.emit_load_val_word_rax(layout, *val, k);
                            self.emit_store_val_word_rax(layout, inst.id, k);
                        }
                        if dst_w > copy_w {
                            self.emit_imm64_rax(0);
                            for k in copy_w..dst_w {
                                self.emit_store_val_word_rax(layout, inst.id, k);
                            }
                        }
                    }
                }
            }
            SsaOp::UnaryOp { op, val } => {
                let vty = layout.val_types.get(val).cloned().unwrap_or(SsaType::U64);
                self.emit_load_val_word_rax(layout, *val, 0);
                match op {
                    UnaryOp::Not => {
                        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    }
                    UnaryOp::Neg if vty == SsaType::F64 => {
                        self.emit(&[0x48, 0xb9]); // MOV RCX, 0x8000_0000_0000_0000
                        self.emit_u64(0x8000_0000_0000_0000);
                        self.emit(&[0x48, 0x31, 0xc8]); // XOR RAX, RCX
                        self.ssa_f64_ops += 1;
                    }
                    UnaryOp::Neg => {
                        self.emit(&[0x48, 0xf7, 0xd8]); // NEG RAX
                    }
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::BinOp { op, lhs, rhs } => {
                let lty = layout.val_types.get(lhs).cloned().unwrap_or(SsaType::U64);
                let rty = layout.val_types.get(rhs).cloned().unwrap_or(SsaType::U64);
                if (lty == SsaType::Str || rty == SsaType::Str)
                    && matches!(op, BinOp::Eq | BinOp::Ne)
                {
                    self.emit_x86_c_runtime_call(
                        "axiom_str_eq",
                        &[*lhs, *rhs],
                        layout,
                        false,
                        None,
                    )?;
                    let setcc = if *op == BinOp::Ne { 0x94 } else { 0x95 };
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, setcc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                    return Ok(());
                }

                let is_fp = lty == SsaType::F64 || rty == SsaType::F64 || inst.ty == SsaType::F64;
                let signed = lty == SsaType::I64 || rty == SsaType::I64 || inst.ty == SsaType::I64;

                self.emit_load_val_word_rax(layout, *lhs, 0);
                self.emit_load_val_word_rcx(layout, *rhs, 0);

                if is_fp {
                    if lty == SsaType::F64 {
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                    } else if lty == SsaType::I64 {
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc0]); // CVTSI2SD XMM0, RAX
                    } else {
                        self.emit_u64_rax_to_xmm0();
                    }
                    if rty == SsaType::F64 {
                        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]); // MOVQ XMM1, RCX
                    } else if rty == SsaType::I64 {
                        self.emit(&[0xf2, 0x48, 0x0f, 0x2a, 0xc9]); // CVTSI2SD XMM1, RCX
                    } else {
                        self.emit_u64_rcx_to_xmm1();
                    }
                    self.ssa_f64_ops += 1;
                    match op {
                        BinOp::Add | BinOp::WrapAdd => {
                            self.emit(&[0xf2, 0x0f, 0x58, 0xc1]); // ADDSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
                        }
                        BinOp::Sub | BinOp::WrapSub => {
                            self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]); // SUBSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                        }
                        BinOp::Mul | BinOp::WrapMul => {
                            self.emit(&[0xf2, 0x0f, 0x59, 0xc1]); // MULSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                        }
                        BinOp::Div => {
                            self.emit(&[0xf2, 0x0f, 0x5e, 0xc1]); // DIVSD
                            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                        }
                        BinOp::Eq => {
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, 0x94, 0xc0, // SETE AL
                                0x0f, 0x9b, 0xc2, // SETNP DL
                                0x20, 0xd0, // AND AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Ne => {
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, 0x95, 0xc0, // SETNE AL
                                0x0f, 0x9a, 0xc2, // SETP DL
                                0x08, 0xd0, // OR AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Lt | BinOp::Le => {
                            let cc = if *op == BinOp::Lt { 0x92 } else { 0x96 };
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, // UCOMISD XMM0, XMM1
                                0x0f, cc, 0xc0, // SETB / SETBE AL
                                0x0f, 0x9b, 0xc2, // SETNP DL
                                0x20, 0xd0, // AND AL, DL
                                0x48, 0x0f, 0xb6, 0xc0, // MOVZX RAX, AL
                            ]);
                        }
                        BinOp::Gt | BinOp::Ge => {
                            let cc = if *op == BinOp::Gt { 0x97 } else { 0x93 };
                            self.emit(&[
                                0x66, 0x0f, 0x2e, 0xc1, 0x0f, cc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0,
                            ]);
                        }
                        _ => {
                            return Err(format!(
                                "`x86_64-fast` unsupported float binary op `{:?}`",
                                op
                            ));
                        }
                    }
                } else {
                    match op {
                        BinOp::Add | BinOp::WrapAdd => self.emit(&[0x48, 0x01, 0xc8]),
                        BinOp::Sub | BinOp::WrapSub => self.emit(&[0x48, 0x29, 0xc8]),
                        BinOp::Mul | BinOp::WrapMul => self.emit(&[0x48, 0x0f, 0xaf, 0xc1]),
                        BinOp::Div => {
                            if signed {
                                self.emit(&[0x48, 0x99, 0x48, 0xf7, 0xf9]);
                            } else {
                                self.emit(&[0x31, 0xd2, 0x48, 0xf7, 0xf1]);
                            }
                        }
                        BinOp::Mod => {
                            if signed {
                                self.emit(&[0x48, 0x99, 0x48, 0xf7, 0xf9, 0x48, 0x89, 0xd0]);
                            } else {
                                self.emit(&[0x31, 0xd2, 0x48, 0xf7, 0xf1, 0x48, 0x89, 0xd0]);
                            }
                        }
                        BinOp::BitAnd | BinOp::And => self.emit(&[0x48, 0x21, 0xc8]),
                        BinOp::BitOr | BinOp::Or => self.emit(&[0x48, 0x09, 0xc8]),
                        BinOp::BitXor => self.emit(&[0x48, 0x31, 0xc8]),
                        BinOp::Shl => self.emit(&[0x48, 0xd3, 0xe0]),
                        BinOp::Shr => {
                            if signed {
                                self.emit(&[0x48, 0xd3, 0xf8]); // SAR
                            } else {
                                self.emit(&[0x48, 0xd3, 0xe8]); // SHR
                            }
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            self.emit(&[0x48, 0x39, 0xc8]); // CMP RAX, RCX
                            let cc = match (op, signed) {
                                (BinOp::Eq, _) => 0x94,
                                (BinOp::Ne, _) => 0x95,
                                (BinOp::Lt, true) => 0x9c,
                                (BinOp::Le, true) => 0x9e,
                                (BinOp::Gt, true) => 0x9f,
                                (BinOp::Ge, true) => 0x9d,
                                (BinOp::Lt, false) => 0x92,
                                (BinOp::Le, false) => 0x96,
                                (BinOp::Gt, false) => 0x97,
                                (BinOp::Ge, false) => 0x93,
                                _ => unreachable!(),
                            };
                            self.emit(&[0x0f, cc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                        }
                    }
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                let w = layout.val_words.get(&inst.id).copied().unwrap_or(1);
                self.emit_load_val_word_r11(layout, *cond, 0);
                for k in 0..w {
                    self.emit_load_val_word_rax(layout, *else_val, k);
                    self.emit_load_val_word_rcx(layout, *then_val, k);
                    self.emit(&[0x4d, 0x85, 0xdb]); // TEST R11, R11
                    self.emit(&[0x48, 0x0f, 0x45, 0xc1]); // CMOVNE RAX, RCX
                    self.emit_store_val_word_rax(layout, inst.id, k);
                }
            }
            SsaOp::Crc32Byte { val } => {
                // Software IEEE 802.3 8-step CRC32 fallback (works on all baseline x86_64 CPUs)
                self.emit_load_val_word_rax(layout, *val, 0);
                self.emit(&[0x89, 0xc0]); // MOV EAX, EAX (zero-extend 32-bit)
                self.emit(&[0xb9, 0x08, 0x00, 0x00, 0x00]); // MOV ECX, 8
                self.emit(&[0xba, 0x20, 0x83, 0xb8, 0xed]); // MOV EDX, 0xEDB88320
                let top = self.code.len();
                self.emit(&[0xd1, 0xe8]); // SHR EAX, 1
                self.emit(&[0x73, 0x02]); // JNC +2
                self.emit(&[0x31, 0xd0]); // XOR EAX, EDX
                self.emit(&[0xff, 0xc9]); // DEC ECX
                self.emit(&[0x0f, 0x85]); // JNZ top
                let p = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(p, top);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::Call { callee, args, .. } => {
                let ret_w = layout.val_words.get(&inst.id).copied().unwrap_or(0);
                if ret_w > 4 {
                    return Err(format!(
                        "`x86_64-fast` supports returning up to 4 flattened fields (`{callee}` returns {ret_w})"
                    ));
                }
                let mut reg_idx = 0usize;
                for (mode, av) in args {
                    let w = if *mode == ParamMode::Mut {
                        1
                    } else {
                        layout.val_words.get(av).copied().unwrap_or(0)
                    };
                    if reg_idx + w > 6 {
                        return Err(format!(
                            "`x86_64-fast` call `{callee}` exceeds 6 flattened argument registers"
                        ));
                    }
                    if w > 0 {
                        let base = layout.val_offs[av];
                        for k in 0..w {
                            self.emit_load_rbp_neg_argreg(base - k * 8, reg_idx);
                            reg_idx += 1;
                        }
                    }
                }
                self.emit(&[0xe8]);
                let p = self.code.len();
                self.emit_i32(0);
                self.call_patches.push((p, callee.clone()));
                if ret_w > 0 {
                    if let Some(&base) = layout.val_offs.get(&inst.id) {
                        for k in 0..ret_w {
                            self.emit_store_rbp_neg_retreg(base - k * 8, k);
                            if ret_w == 1 && k == 0 {
                                if let Some(preg) = self.reg_cache.pin_on_def(inst.id) {
                                    self.emit_mov_rr(preg, 0);
                                }
                            }
                        }
                    }
                }
            }
            SsaOp::ExternCall {
                callee,
                args,
                ret_ty,
            } => {
                let expect_f64 = *ret_ty == TypeExpr::F64;
                let is_bool_ret = *ret_ty == TypeExpr::Bool;
                self.emit_x86_c_runtime_call(callee, args, layout, is_bool_ret, Some(expect_f64))?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::RuntimeCall { callee, args } => {
                if !self.jit_mode
                    && matches!(callee.as_str(), "axiom_arena_enter" | "axiom_arena_exit")
                {
                    return Ok(());
                }
                let arg_ids: Vec<ValueId> = args.iter().map(|(_, v)| *v).collect();
                let is_i8_bool = inst.ty == SsaType::Bool;
                self.emit_x86_c_runtime_call(callee, &arg_ids, layout, is_i8_bool, None)?;
                if layout.val_words.get(&inst.id).copied().unwrap_or(0) > 0 {
                    self.emit_store_val_word_rax(layout, inst.id, 0);
                }
            }
            SsaOp::VecGet {
                vec_val,
                idx,
                unchecked,
                ..
            } => {
                if *unchecked {
                    self.emit_load_val_word_r11(layout, *vec_val, 0);
                    self.emit_load_val_word_rcx(layout, *idx, 0);
                    self.emit(&[0x4d, 0x8b, 0x1b]); // MOV R11, [R11] (AxVec.data)
                    self.emit(&[0x49, 0x8b, 0x04, 0xcb]); // MOV RAX, [R11 + RCX*8]
                } else {
                    self.emit_x86_c_runtime_call(
                        "axiom_vec_get",
                        &[*vec_val, *idx],
                        layout,
                        false,
                        None,
                    )?;
                }
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::VecSet {
                vec_val,
                idx,
                val,
                unchecked,
                ..
            } => {
                if *unchecked {
                    self.emit_load_val_word_r11(layout, *vec_val, 0);
                    self.emit_load_val_word_rcx(layout, *idx, 0);
                    self.emit_load_val_word_rax(layout, *val, 0);
                    self.emit(&[0x4d, 0x8b, 0x1b]); // MOV R11, [R11]
                    self.emit(&[0x49, 0x89, 0x04, 0xcb]); // MOV [R11 + RCX*8], RAX
                } else {
                    self.emit_x86_c_runtime_call(
                        "axiom_vec_set",
                        &[*vec_val, *idx, *val],
                        layout,
                        false,
                        None,
                    )?;
                }
            }
            SsaOp::VecLen { vec_val, .. } => {
                self.emit_load_val_word_r11(layout, *vec_val, 0);
                self.emit(&[0x49, 0x8b, 0x43, 0x08]); // MOV RAX, [R11 + 8] (AxVec.len)
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::MethodCall {
                receiver_val: Some(rv),
                method,
                args,
                ..
            } if method == "push" && args.len() == 1 => {
                self.emit_x86_c_runtime_call(
                    "axiom_vec_push",
                    &[*rv, args[0].1],
                    layout,
                    false,
                    None,
                )?;
            }
            SsaOp::Print { args } => {
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Some(lit) = layout.const_strs.get(a) {
                        self.emit_write_literal(lit.as_bytes());
                    } else {
                        let ty = layout.val_types.get(a).cloned().unwrap_or(SsaType::U64);
                        if ty == SsaType::Str {
                            // Inline NUL-terminated strlen + Linux SYS_write(1, RSI, RDX)
                            self.emit_load_val_word_rax(layout, *a, 0);
                            self.emit(&[0x48, 0x89, 0xc6]); // MOV RSI, RAX
                            self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
                            self.emit(&[
                                0x80, 0x3c, 0x16, 0x00, // CMP BYTE PTR [RSI+RDX], 0
                                0x74, 0x05, // JE done (+5 = 3-byte INC + 2-byte JMP)
                                0x48, 0xff, 0xc2, // INC RDX
                                0xeb, 0xf5, // JMP -11 (back to CMP)
                            ]);
                            self.emit(&[0xb8, 0x01, 0x00, 0x00, 0x00]); // MOV EAX, 1 (SYS_write)
                            self.emit(&[0xbf, 0x01, 0x00, 0x00, 0x00]); // MOV EDI, 1 (stdout)
                            self.emit(&[0x0f, 0x05]); // SYSCALL
                        } else {
                            self.emit_load_val_word_rax(layout, *a, 0);
                            self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                            let helper = if ty == SsaType::I64 {
                                self.needs_print_i64 = true;
                                "__axiom_x64_print_i64"
                            } else {
                                self.needs_print_u64 = true;
                                "__axiom_x64_print_u64"
                            };
                            self.emit(&[0xe8]);
                            let p = self.code.len();
                            self.emit_i32(0);
                            self.call_patches.push((p, helper.to_string()));
                        }
                    }
                }
                self.emit_write_literal(b"\n");
            }
            SsaOp::Assert { cond } => {
                self.emit_load_val_word_rax(layout, *cond, 0);
                self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x85]); // TEST RAX, RAX; JNZ ok
                let j_ok = self.code.len();
                self.emit_i32(0);
                self.emit(&[0xb8, 0x3c, 0x00, 0x00, 0x00]); // MOV EAX, 60 (SYS_exit)
                self.emit(&[0xbf, 0x66, 0x00, 0x00, 0x00]); // MOV EDI, 102
                self.emit(&[0x0f, 0x05]); // SYSCALL
                let ok_pos = self.code.len();
                self.patch_rel32(j_ok, ok_pos);
            }
            SsaOp::Trap => {
                self.emit(&[0xb8, 0x3c, 0x00, 0x00, 0x00]);
                self.emit(&[0xbf, 0x66, 0x00, 0x00, 0x00]);
                self.emit(&[0x0f, 0x05]);
            }
            SsaOp::CtxLoad { ctx_ptr, idx, .. } => {
                self.emit_load_val_word_r11(layout, *ctx_ptr, 0);
                self.emit(&[0x49, 0x8b, 0x83]); // MOV RAX, [R11 + idx*8]
                self.emit_i32((*idx * 8) as i32);
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::ParForCall {
                start,
                end,
                worker,
                captures,
            } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xec]);
                    self.emit_u32(cap_bytes as u32);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word_rax(layout, cv, 0);
                        self.emit(&[0x48, 0x89, 0x84, 0x24]); // MOV [RSP + ci*8], RAX
                        self.emit_i32((ci * 8) as i32);
                    }
                    self.emit(&[0x48, 0x89, 0xe2]); // MOV RDX, RSP
                } else {
                    self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
                }
                self.emit_load_rbp_neg_argreg(layout.val_offs[start], 0); // RDI = start
                self.emit_load_rbp_neg_argreg(layout.val_offs[end], 1); // RSI = end
                self.emit(&[0xe8]);
                let p = self.code.len();
                self.emit_i32(0);
                self.call_patches.push((p, worker.clone()));
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xc4]);
                    self.emit_u32(cap_bytes as u32);
                }
            }
            SsaOp::ParallelCall { workers, captures } => {
                let cap_bytes = (captures.len() * 8).div_ceil(16) * 16;
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xec]);
                    self.emit_u32(cap_bytes as u32);
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word_rax(layout, cv, 0);
                        self.emit(&[0x48, 0x89, 0x84, 0x24]);
                        self.emit_i32((ci * 8) as i32);
                    }
                }
                for w in workers {
                    if cap_bytes > 0 {
                        self.emit(&[0x48, 0x89, 0xe7]); // MOV RDI, RSP
                    } else {
                        self.emit(&[0x31, 0xff]); // XOR EDI, EDI
                    }
                    self.emit(&[0xe8]);
                    let p = self.code.len();
                    self.emit_i32(0);
                    self.call_patches.push((p, w.clone()));
                }
                if cap_bytes > 0 {
                    self.emit(&[0x48, 0x81, 0xc4]);
                    self.emit_u32(cap_bytes as u32);
                }
            }
            SsaOp::SpawnCall { worker, captures } => {
                if !self.jit_mode {
                    return Err(
                        "`x86_64-fast` standalone does not support `spawn` — use `--jit` or `axiom build`"
                            .into(),
                    );
                }
                let (spawn_addr, _) =
                    crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_spawn_task")
                        .ok_or_else(|| {
                            "missing x86_64 JIT symbol `axiom_spawn_task`".to_string()
                        })?;
                if captures.is_empty() {
                    self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                    let rel_pos = self.code.len();
                    self.emit_i32(0);
                    self.fn_addr_patches.push((rel_pos, worker.clone()));
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    self.emit(&[0x31, 0xf6]); // XOR ESI, ESI
                    self.emit(&[0x49, 0xbb]);
                    self.emit_u64(spawn_addr);
                    self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
                } else {
                    let (malloc_addr, _) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("malloc")
                            .ok_or_else(|| "missing x86_64 JIT symbol `malloc`".to_string())?;
                    self.emit_imm64_rax((captures.len() * 8) as u64);
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    self.emit(&[0x49, 0xbb]);
                    self.emit_u64(malloc_addr);
                    self.emit(&[0x41, 0xff, 0xd3]); // CALL R11 -> RAX = heap ctx
                    self.emit(&[0x49, 0x89, 0xc3]); // MOV R11, RAX
                    for (ci, &cv) in captures.iter().enumerate() {
                        self.emit_load_val_word_rax(layout, cv, 0);
                        self.emit(&[0x49, 0x89, 0x83]); // MOV [R11 + ci*8], RAX
                        self.emit_i32((ci * 8) as i32);
                    }
                    self.emit(&[0x4c, 0x89, 0xde]); // MOV RSI, R11 (ctx)
                    self.emit(&[0x48, 0x8d, 0x05]); // LEA RAX, [RIP + rel32]
                    let rel_pos = self.code.len();
                    self.emit_i32(0);
                    self.fn_addr_patches.push((rel_pos, worker.clone()));
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX (worker)
                    self.emit(&[0x49, 0xbb]);
                    self.emit_u64(spawn_addr);
                    self.emit(&[0x41, 0xff, 0xd3]);
                }
            }
            SsaOp::GlobalClockNow => {
                self.emit_x86_c_runtime_call("axiom_clock_now", &[], layout, false, Some(false))?;
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::GlobalRandNext => {
                self.emit_x86_c_runtime_call(
                    "axiom_rand_next_u64",
                    &[],
                    layout,
                    false,
                    Some(false),
                )?;
                self.emit_store_val_word_rax(layout, inst.id, 0);
            }
            SsaOp::TableOp(_)
            | SsaOp::GlobalAuditRecord
            | SsaOp::MethodCall { .. }
            | SsaOp::LoadVar(_)
            | SsaOp::StoreVar(_, _) => {
                return Err(format!(
                    "`x86_64-fast` backend does not support SSA op `{:?}` — use `axiom build`",
                    inst.op
                ));
            }
        }
        Ok(())
    }

    fn emit_x86_c_runtime_call(
        &mut self,
        callee: &str,
        args: &[ValueId],
        layout: &X86FullSsaLayout,
        i8_bool_ret: bool,
        expected_ret_f64: Option<bool>,
    ) -> Result<(), String> {
        if !self.jit_mode {
            return Err(format!(
                "`x86_64-fast` standalone cannot call runtime `{callee}` — use `--jit` or `axiom build`"
            ));
        }
        let (addr, ret_f64) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)
            .ok_or_else(|| {
                format!(
                    "`x86_64` JIT does not support runtime symbol `{callee}` — use `axiom build`"
                )
            })?;
        if let Some(exp) = expected_ret_f64 {
            if exp != ret_f64 {
                return Err(format!(
                    "`x86_64` JIT extern fn `{callee}` return ABI mismatch with built-in runtime symbol"
                ));
            }
        }
        let mut gi = 0usize;
        let mut fi = 0u8;
        for &av in args {
            let is_fp = layout.val_types.get(&av) == Some(&SsaType::F64);
            if is_fp {
                if fi >= 8 {
                    return Err(format!("`x86_64` JIT call `{callee}` exceeds 8 XMM args"));
                }
                self.emit_load_val_word_rax(layout, av, 0);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | (fi << 3)]); // MOVQ XMM{fi}, RAX
                fi += 1;
            } else {
                if gi >= 6 {
                    return Err(format!("`x86_64` JIT call `{callee}` exceeds 6 int args"));
                }
                if let Some(&base) = layout.val_offs.get(&av) {
                    self.emit_load_rbp_neg_argreg(base, gi);
                } else {
                    // Materialize dummy 0 for zero-width (Unit) argument
                    match gi {
                        0 => self.emit(&[0x31, 0xff]),
                        1 => self.emit(&[0x31, 0xf6]),
                        2 => self.emit(&[0x31, 0xd2]),
                        3 => self.emit(&[0x31, 0xc9]),
                        4 => self.emit(&[0x45, 0x31, 0xc0]),
                        5 => self.emit(&[0x45, 0x31, 0xc9]),
                        _ => unreachable!(),
                    }
                }
                gi += 1;
            }
        }
        self.emit(&[0x49, 0xbb]); // MOV R11, imm64
        self.emit_u64(addr);
        self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
        } else if i8_bool_ret {
            self.emit(&[0x84, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
        }
        Ok(())
    }

    // ========================================================================
    // Pure-SSA x86_64 Baseline SSE2 128-bit SIMD Reduction Codegen
    // ========================================================================

    fn emit_sse2_vec_accum_xmm4_xmm5(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(&[0x66, 0x0f, 0xd4, 0xe2]); // PADDQ XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0xd4, 0xeb]); // PADDQ XMM5, XMM3
            }
            2 => {
                self.emit(&[0x66, 0x0f, 0xef, 0xe2]); // PXOR XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0xef, 0xeb]); // PXOR XMM5, XMM3
            }
            _ => {
                self.emit(&[0x66, 0x0f, 0x58, 0xe2]); // ADDPD XMM4, XMM2
                self.emit(&[0x66, 0x0f, 0x58, 0xeb]); // ADDPD XMM5, XMM3
            }
        }
    }

    fn emit_sse2_hreduce_xmm4_xmm5_to_rax(&mut self, rop: u8) {
        match rop {
            0 | 1 => {
                self.emit(&[0x66, 0x0f, 0xd4, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0x66, 0x0f, 0xd4, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
            2 => {
                self.emit(&[0x66, 0x0f, 0xef, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0x66, 0x0f, 0xef, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
            _ => {
                self.emit(&[0x66, 0x0f, 0x58, 0xe5]);
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]);
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]);
                self.emit(&[0xf2, 0x0f, 0x58, 0xe2]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]);
            }
        }
    }

    fn emit_sse2_combine_rax_into_alloca(
        &mut self,
        layout: &X86FullSsaLayout,
        acc_slot: ValueId,
        rop: u8,
    ) {
        // RAX holds delta; preserves R9, R10, R11!
        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
        let acc_off = layout.alloca_offs[&acc_slot];
        self.emit_load_rbp_neg_rax(acc_off);
        match rop {
            0 => self.emit(&[0x48, 0x01, 0xc8]),
            1 => self.emit(&[0x48, 0x29, 0xc8]),
            2 => self.emit(&[0x48, 0x31, 0xc8]),
            3 => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]);
                self.emit(&[0xf2, 0x0f, 0x58, 0xc1]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
            _ => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]);
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]);
                self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]);
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
        }
        self.emit_store_rbp_neg_rax(acc_off);
    }

    fn emit_inc_alloca_by_1(&mut self, layout: &X86FullSsaLayout, slot: ValueId) {
        let off = layout.alloca_offs[&slot];
        self.emit_load_rbp_neg_rax(off);
        self.emit(&[0x48, 0xff, 0xc0]); // INC RAX
        self.emit_store_rbp_neg_rax(off);
    }

    fn emit_ssa_sse2_simd_loop(
        &mut self,
        ssa: &SsaFn,
        sl: &SsaSimdLoop,
        layout: &X86FullSsaLayout,
    ) -> Result<(), String> {
        let iv_off = layout.alloca_offs[&sl.iv_slot];
        let jcc_ge: u8 = if sl.signed { 0x8d } else { 0x83 }; // JGE / JAE

        match &sl.kind {
            SsaSimdKind::VecStream {
                vec_val,
                vec_slot,
                checked,
            } => {
                // RCX = start, RAX = end
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // Pre-loop bounds check: BOTH `start < len` (unsigned — catches negative signed
                // start!) AND `end <= len` (unsigned) before computing `data + start*8`!
                if *checked {
                    if let Some((oob_addr, _)) =
                        crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                    {
                        self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                        if let Some(vs) = vec_slot {
                            self.emit_load_rbp_neg_rax(layout.alloca_offs[vs]);
                        } else {
                            self.emit_load_val_word_rax(layout, *vec_val, 0);
                        }
                        self.emit(&[0x48, 0x3b, 0x48, 0x08]); // CMP RCX, [RAX + 8] (unsigned start < len)
                        self.emit(&[0x0f, 0x82]); // JB .check_end
                        let j_start_ok = self.code.len();
                        self.emit_i32(0);
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                        self.emit(&[0x48, 0x89, 0xce]); // MOV RSI, RCX (start)
                        self.emit(&[0x48, 0xb8]);
                        self.emit_u64(oob_addr);
                        self.emit(&[0xff, 0xd0]); // CALL RAX
                        let check_end = self.code.len();
                        self.patch_rel32(j_start_ok, check_end);

                        self.emit(&[0x4c, 0x3b, 0x40, 0x08]); // CMP R8, [RAX + 8] (unsigned end <= len)
                        self.emit(&[0x0f, 0x86]); // JBE .in_bounds
                        let j_inb = self.code.len();
                        self.emit_i32(0);
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                        self.emit(&[0x4c, 0x89, 0xc6]); // MOV RSI, R8
                        self.emit(&[0x48, 0xff, 0xce]); // DEC RSI
                        self.emit(&[0x48, 0xb8]);
                        self.emit_u64(oob_addr);
                        self.emit(&[0xff, 0xd0]); // CALL RAX
                        let inb = self.code.len();
                        self.patch_rel32(j_inb, inb);
                        self.emit(&[0x4c, 0x89, 0xc0]); // MOV RAX, R8 (restore end)
                    }
                }

                // R10 = (end - start) >> 2, R9 = (end - start) & 3
                self.emit(&[0x48, 0x29, 0xc8]); // SUB RAX, RCX
                self.emit(&[0x49, 0x89, 0xc2]); // MOV R10, RAX
                self.emit(&[0x49, 0xc1, 0xea, 0x02]); // SHR R10, 2
                self.emit(&[0x49, 0x89, 0xc1]); // MOV R9, RAX
                self.emit(&[0x49, 0x83, 0xe1, 0x03]); // AND R9, 3

                // R11 = ((AxVec*)v)->data + start * 8
                if let Some(vs) = vec_slot {
                    self.emit_load_rbp_neg_rax(layout.alloca_offs[vs]);
                } else {
                    self.emit_load_val_word_rax(layout, *vec_val, 0);
                }
                self.emit(&[0x4c, 0x8b, 0x18]); // MOV R11, [RAX]
                self.emit(&[0x4d, 0x8d, 0x1c, 0xcb]); // LEA R11, [R11 + RCX*8]

                self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
                self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5
                self.emit(&[0x4d, 0x85, 0xd2]); // TEST R10, R10
                self.emit(&[0x0f, 0x84]); // JZ skip_vec
                let j_skip_vec = self.code.len();
                self.emit_i32(0);

                let vec_top = self.code.len();
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x13]); // MOVDQU XMM2, [R11]
                self.emit(&[0xf3, 0x41, 0x0f, 0x6f, 0x5b, 0x10]); // MOVDQU XMM3, [R11+16]
                self.emit(&[0x49, 0x83, 0xc3, 0x20]); // ADD R11, 32
                self.emit_sse2_vec_accum_xmm4_xmm5(sl.rop);
                self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                self.emit(&[0x0f, 0x85]); // JNZ vec_top
                let j_back = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_back, vec_top);

                let skip_vec = self.code.len();
                self.patch_rel32(j_skip_vec, skip_vec);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder (0..3 elements)
                self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                self.emit(&[0x0f, 0x84]); // JZ done
                let j_skip_rem = self.code.len();
                self.emit_i32(0);

                let rem_top = self.code.len();
                self.emit(&[0x49, 0x8b, 0x03]); // MOV RAX, [R11]
                self.emit(&[0x49, 0x83, 0xc3, 0x08]); // ADD R11, 8
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                self.emit(&[0x0f, 0x85]); // JNZ rem_top
                let j_rback = self.code.len();
                self.emit_i32(0);
                self.patch_rel32(j_rback, rem_top);

                let done = self.code.len();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_skip_rem, done);
            }
            SsaSimdKind::PureCompute {
                lane_insts,
                rhs_val,
            } => {
                let body_insts = &ssa.blocks[sl.body_bb].insts;
                let vec_end_off = layout.simd_scratch_off.expect("simd scratch slot");

                // Guard: if start >= end -> done
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_done = self.code.len();
                self.emit_i32(0);

                // vec_end = end - ((end - start) & 3)
                self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX
                self.emit(&[0x48, 0x29, 0xca]); // SUB RDX, RCX
                self.emit(&[0x48, 0x83, 0xe2, 0x03]); // AND RDX, 3
                self.emit(&[0x48, 0x29, 0xd0]); // SUB RAX, RDX
                self.emit_store_rbp_neg_rax(vec_end_off);

                self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
                self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5

                let vec_top = self.code.len();
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_rbp_neg_rax(vec_end_off);
                self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                self.emit(&[0x0f, jcc_ge]);
                let j_vec_exit = self.code.len();
                self.emit_i32(0);

                // 4x unrolled SSA lane evaluations packed into XMM2 & XMM3
                for lane in 0..4 {
                    for &ii in lane_insts {
                        self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                    }
                    self.emit_load_val_word_rax(layout, *rhs_val, 0);
                    match lane {
                        0 => self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd0]), // MOVQ XMM2, RAX
                        1 => {
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
                            self.emit(&[0x66, 0x0f, 0x6c, 0xd6]); // PUNPCKLQDQ XMM2, XMM6
                        }
                        2 => self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd8]), // MOVQ XMM3, RAX
                        _ => {
                            self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
                            self.emit(&[0x66, 0x0f, 0x6c, 0xde]); // PUNPCKLQDQ XMM3, XMM6
                        }
                    }
                    self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                }

                self.emit_sse2_vec_accum_xmm4_xmm5(sl.rop);
                let j_vback = self.emit_jmp_placeholder();
                self.patch_rel32(j_vback, vec_top);

                let vec_done = self.code.len();
                self.patch_rel32(j_vec_exit, vec_done);

                self.emit_sse2_hreduce_xmm4_xmm5_to_rax(sl.rop);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);

                // Scalar remainder loop (0..3 iterations)
                let rem_top = self.code.len();
                self.emit_load_rbp_neg_rcx(iv_off);
                self.emit_load_val_word_rax(layout, sl.end_val, 0);
                self.emit(&[0x48, 0x39, 0xc1]);
                self.emit(&[0x0f, jcc_ge]);
                let j_rem_exit = self.code.len();
                self.emit_i32(0);
                for &ii in lane_insts {
                    self.emit_full_ssa_inst(&body_insts[ii], layout)?;
                }
                self.emit_load_val_word_rax(layout, *rhs_val, 0);
                self.emit_sse2_combine_rax_into_alloca(layout, sl.acc_slot, sl.rop);
                self.emit_inc_alloca_by_1(layout, sl.iv_slot);
                let j_rback = self.emit_jmp_placeholder();
                self.patch_rel32(j_rback, rem_top);

                let done = self.code.len();
                self.patch_rel32(j_done, done);
                self.patch_rel32(j_rem_exit, done);
            }
        }
        Ok(())
    }

    fn finalize(&mut self) -> Result<(), String> {
        if self.needs_print_u64 {
            self.emit_print_int_helper("__axiom_x64_print_u64", false);
        }
        if self.needs_print_i64 {
            self.emit_print_int_helper("__axiom_x64_print_i64", true);
        }

        let mut pool: HashMap<Vec<u8>, usize> = HashMap::new();
        let patches = std::mem::take(&mut self.str_patches);
        for (rel_pos, raw) in patches {
            let target = if let Some(&existing) = pool.get(&raw) {
                existing
            } else {
                let pos = self.code.len();
                self.code.extend_from_slice(&raw);
                pool.insert(raw, pos);
                pos
            };
            self.patch_rel32(rel_pos, target);
        }

        let calls = std::mem::take(&mut self.call_patches);
        for (rel_pos, callee) in calls {
            let &tgt = self
                .fn_offsets
                .get(&callee)
                .ok_or_else(|| format!("unresolved x86_64 fn `{}`", callee))?;
            self.patch_rel32(rel_pos, tgt);
        }

        let fn_addrs = std::mem::take(&mut self.fn_addr_patches);
        for (rel_pos, callee) in fn_addrs {
            let &tgt = self
                .fn_offsets
                .get(&callee)
                .ok_or_else(|| format!("unresolved x86_64 handler fn `{}`", callee))?;
            self.patch_rel32(rel_pos, tgt);
        }
        Ok(())
    }

    fn package_elf64(&mut self) -> Result<Vec<u8>, String> {
        self.finalize()?;
        let base_vaddr: u64 = 0x40_0000;
        let ehdr_sz: u64 = 64;
        let phdr_sz: u64 = 56;
        let code_off: u64 = ehdr_sz + phdr_sz;
        let entry_vaddr: u64 = base_vaddr + code_off;
        let total_sz: u64 = code_off + self.code.len() as u64;

        let mut elf = Vec::with_capacity(total_sz as usize);
        elf.extend_from_slice(b"\x7fELF");
        elf.extend_from_slice(&[2, 1, 1, 0]);
        elf.extend_from_slice(&[0u8; 8]);
        elf.extend_from_slice(&2u16.to_le_bytes());
        elf.extend_from_slice(&62u16.to_le_bytes());
        elf.extend_from_slice(&1u32.to_le_bytes());
        elf.extend_from_slice(&entry_vaddr.to_le_bytes());
        elf.extend_from_slice(&ehdr_sz.to_le_bytes());
        elf.extend_from_slice(&0u64.to_le_bytes());
        elf.extend_from_slice(&0u32.to_le_bytes());
        elf.extend_from_slice(&(ehdr_sz as u16).to_le_bytes());
        elf.extend_from_slice(&(phdr_sz as u16).to_le_bytes());
        elf.extend_from_slice(&1u16.to_le_bytes());
        elf.extend_from_slice(&0u16.to_le_bytes());
        elf.extend_from_slice(&0u16.to_le_bytes());
        elf.extend_from_slice(&0u16.to_le_bytes());

        elf.extend_from_slice(&1u32.to_le_bytes());
        elf.extend_from_slice(&5u32.to_le_bytes());
        elf.extend_from_slice(&0u64.to_le_bytes());
        elf.extend_from_slice(&base_vaddr.to_le_bytes());
        elf.extend_from_slice(&base_vaddr.to_le_bytes());
        elf.extend_from_slice(&total_sz.to_le_bytes());
        elf.extend_from_slice(&total_sz.to_le_bytes());
        elf.extend_from_slice(&0x1000u64.to_le_bytes());

        elf.extend_from_slice(&self.code);
        Ok(elf)
    }
}

/// Compile an Axiom module directly into a standalone 64-bit Linux x86_64 ELF64 executable
/// in sub-millisecond time (ZERO LLVM, ZERO gcc, ZERO ld, ZERO libc).
pub fn compile_to_x86_64_fast(
    module: &Module,
    out_bin: &Path,
) -> Result<X86FastBuildResult, String> {
    let t0 = Instant::now();
    let mut m = module.clone();
    let _mono = specialize_module(&mut m);
    let mut opt_stats = optimize_module_for_codegen(&mut m);

    let mut emitter = X86Emitter::new(&m)?;
    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`x86_64-fast` requires a `fn main()` entry point".to_string())?;
    let main_kind = ValKind::from_type(&main_fn.ret_ty);

    emitter.emit_start_stub(main_kind);
    let lowering = SsaLowering::new(&m);
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f, &lowering)?;
        }
    }
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    let code_end_bytes = emitter.code.len();
    let elf = emitter.package_elf64()?;
    let fn_pc_ranges = compute_x86_elf64_pc_ranges(&emitter.fn_offsets, code_end_bytes);
    fs::write(out_bin, &elf)
        .map_err(|e| format!("failed writing ELF64 `{}`: {}", out_bin.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(out_bin, fs::Permissions::from_mode(0o755));
    }

    Ok(X86FastBuildResult {
        bin_path: out_bin.to_path_buf(),
        code_bytes: emitter.code.len(),
        elf_bytes: elf.len(),
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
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

fn compute_x86_elf64_pc_ranges(
    fn_offsets: &HashMap<String, usize>,
    code_end_bytes: usize,
) -> Vec<(String, u64, u64)> {
    // Matches `package_elf64`: base_vaddr = 0x40_0000, code_off = 64 + 56 = 0x78.
    const TEXT_BASE: u64 = 0x40_0078;
    let mut ordered: Vec<(&String, usize)> = fn_offsets.iter().map(|(k, &v)| (k, v)).collect();
    ordered.sort_by_key(|(_, off)| *off);
    let mut out = Vec::with_capacity(ordered.len());
    for (idx, (name, start_b)) in ordered.iter().enumerate() {
        let end_b = ordered
            .get(idx + 1)
            .map(|(_, next_b)| *next_b)
            .unwrap_or(code_end_bytes)
            .max(*start_b + 1);
        if !name.starts_with("__axiom_print_") {
            out.push((
                (*name).clone(),
                TEXT_BASE + (*start_b as u64),
                TEXT_BASE + (end_b as u64),
            ));
        }
    }
    out
}

/// Compile an Axiom module into raw System V AMD64 machine bytes ready for zero-disk `mmap` JIT.
pub fn compile_to_x86_64_jit_bytes(module: &Module) -> Result<X86JitCompiled, String> {
    let t0 = Instant::now();
    let mut m = module.clone();
    let _mono = specialize_module(&mut m);
    let mut opt_stats = optimize_module_for_codegen(&mut m);

    let mut emitter = X86Emitter::new(&m)?;
    emitter.jit_mode = true;
    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`x86_64` JIT requires a `fn main()` entry point".to_string())?;
    let main_kind_tag = match ValKind::from_type(&main_fn.ret_ty) {
        ValKind::Unsigned => 0,
        ValKind::Signed => 1,
        ValKind::Float => 2,
        ValKind::Bool => 3,
    };

    emitter.emit_jit_entry_stub();
    let lowering = SsaLowering::new(&m);
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f, &lowering)?;
        }
    }
    emitter.finalize()?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    Ok(X86JitCompiled {
        bytes: emitter.code,
        pinned_strings: emitter.pinned_strings,
        pinned_memo_tables: emitter.pinned_memo_tables,
        memo_fn_count: emitter.memo_fn_count,
        main_kind_tag,
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
        simd_loops_vectorized: emitter.simd_loops_vectorized,
        regalloc_reused_regs: emitter.regalloc_reused_regs,
        stack_spills_avoided: emitter.stack_spills_avoided,
        ssa_direct_fns: emitter.ssa_direct_fns,
        ssa_loops_unrolled: emitter.ssa_loops_unrolled,
        ssa_spills_used: emitter.ssa_spills_used,
        ssa_f64_ops: emitter.ssa_f64_ops,
    })
}

/// Zero-Disk In-Process Linux x86_64 `mmap(RWX)` JIT compilation & execution!
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn jit_run_x86_64(module: &Module) -> Result<Arm64JitResult, String> {
    use crate::codegen_arm64::JitValue;
    use std::ffi::c_void;

    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x02;
    const MAP_ANONYMOUS: i32 = 0x20;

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
    }

    let t_total = Instant::now();
    let compiled = compile_to_x86_64_jit_bytes(module)?;
    let map_sz = compiled.bytes.len().max(16).div_ceil(4096) * 4096;
    let map_failed = (!0usize) as *mut c_void;
    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            map_sz,
            PROT_READ | PROT_WRITE | PROT_EXEC,
            MAP_PRIVATE | MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if ptr == map_failed || ptr.is_null() {
        return Err("Linux x86_64 mmap(RWX) failed".into());
    }

    let raw_ret: u64;
    let exec_ns: u128;
    unsafe {
        std::ptr::copy_nonoverlapping(
            compiled.bytes.as_ptr(),
            ptr as *mut u8,
            compiled.bytes.len(),
        );
        let entry: extern "C" fn() -> u64 = std::mem::transmute(ptr);
        let t_exec = Instant::now();
        raw_ret = entry();
        crate::backend::jit_rt::axiom_spawn_wait_all();
        exec_ns = t_exec.elapsed().as_nanos();
        munmap(ptr, map_sz);
    }

    let value = match compiled.main_kind_tag {
        1 => JitValue::I64(raw_ret as i64),
        2 => JitValue::F64(f64::from_bits(raw_ret)),
        3 => JitValue::Bool(raw_ret != 0),
        _ => JitValue::U64(raw_ret),
    };

    Ok(Arm64JitResult {
        value,
        insn_count: compiled.bytes.len(),
        compile_us: compiled.compile_us,
        exec_ns,
        total_us: t_total.elapsed().as_micros(),
        opt_stats: compiled.opt_stats,
        memo_fn_count: compiled.memo_fn_count,
        inlined_calls: 0,
        fn_cache_hits: 0,
        simd_loops_vectorized: compiled.simd_loops_vectorized,
        regalloc_reused_regs: compiled.regalloc_reused_regs,
        stack_spills_avoided: compiled.stack_spills_avoided,
        ssa_direct_fns: compiled.ssa_direct_fns,
        ssa_loops_unrolled: compiled.ssa_loops_unrolled,
        ssa_spills_used: compiled.ssa_spills_used,
        ssa_f64_ops: compiled.ssa_f64_ops,
    })
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn jit_run_x86_64(module: &Module) -> Result<Arm64JitResult, String> {
    let _compiled = compile_to_x86_64_jit_bytes(module)?;
    Err("in-process Linux x86_64 mmap JIT requires x86_64-unknown-linux-gnu".into())
}

/// Platform-dispatching native zero-disk JIT (`MAP_JIT` on Apple Silicon, `mmap(RWX)` on Linux x86_64)!
pub fn jit_run_native(module: &Module) -> Result<Arm64JitResult, String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        crate::codegen_arm64::jit_run_arm64(module)
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        jit_run_x86_64(module)
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        let _ = module;
        Err("in-process native JIT requires Apple Silicon macOS or Linux x86_64".into())
    }
}
