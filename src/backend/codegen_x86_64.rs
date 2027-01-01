//! Ultra-Fast Direct Linux x86_64 (AMD64) ELF64 & Zero-Disk `mmap` JIT Backend.
//!
//! Compiles Axiom modules directly from unified Middle-End SSA IR (`SsaFn`) into standalone
//! 64-bit Linux x86_64 ELF64 executables (`--target x86_64-fast`) AND in-process `mmap(RWX)` JIT
//! machine code (`--jit`) with **ZERO LLVM, ZERO `gcc`, ZERO `ld`, ZERO `libc`, ZERO AST fallback**!

mod fn_cache;
mod full_ssa;
pub(crate) mod intrinsics;

use self::fn_cache::{CachedX86FnCode, Mode};
use crate::ast::*;
use crate::backend::fast::FastModule;
use crate::backend::jit_rt::JitError;
use crate::backend::layout::NativeTypeLayout;
use crate::backend::table::Tables;
use crate::codegen_arm64::Arm64JitResult;
use crate::egraph::OptStats;
use crate::frontend::fn_key::Digest;
use crate::opt::ssa::{
    BasicBlock, BlockId, SsaFn, SsaInst, SsaLowering, SsaOp, SsaSimdKind, SsaSimdLoop, SsaType,
    Terminator, ValueId, VecSimdOp, detect_ssa_simd_loops,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct X86FastBuildResult {
    pub bin_path: PathBuf,
    pub code_bytes: usize,
    pub elf_bytes: usize,
    pub compile_us: u128,
    pub opt_stats: OptStats,
    pub fn_cache_hits: usize,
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
    pub fn_cache_hits: usize,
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

fn ssa_is_self_recursive(ssa: &SsaFn) -> bool {
    ssa.blocks.iter().any(|bb| {
        bb.insts
            .iter()
            .any(|i| matches!(&i.op, SsaOp::Call { callee, .. } if callee == &ssa.name))
    })
}

struct CompiledX86Fn {
    name: String,
    code: Vec<u8>,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>,
    str_patches: Vec<(usize, Vec<u8>)>,
    pinned_strings: Vec<std::ffi::CString>,
    new_cache_entries: Vec<(Digest, Mode, CachedX86FnCode)>,
    needs_print_u64: bool,
    needs_print_i64: bool,
    simd_loops_vectorized: usize,
    regalloc_reused_regs: usize,
    stack_spills_avoided: usize,
    ssa_direct_fns: usize,
    ssa_loops_unrolled: usize,
    ssa_spills_used: usize,
    ssa_f64_ops: usize,
    ssa_opt_stats: OptStats,
}

struct X86Emitter {
    code: Vec<u8>,
    fn_offsets: BTreeMap<String, usize>,
    layout: NativeTypeLayout,
    tables: Tables,
    call_patches: Vec<(usize, String)>,
    fn_addr_patches: Vec<(usize, String)>,
    str_patches: Vec<(usize, Vec<u8>)>,
    needs_print_u64: bool,
    needs_print_i64: bool,
    jit_mode: bool,
    obj_mode: bool,
    obj_ext_calls: Vec<(usize, String)>,
    pinned_strings: Vec<std::ffi::CString>,
    jit_str_patches: Vec<(usize, Vec<u8>)>,
    jit_rt_patches: Vec<(usize, String)>,
    pinned_memo_tables: Vec<Box<[u64]>>,
    memo_fn_count: usize,
    fn_cache_hits: usize,
    cur_fn_used_abs_addr: bool,
    new_cache_entries: Vec<(Digest, Mode, CachedX86FnCode)>,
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
        let tables = Tables::new(m)?;
        let layout = NativeTypeLayout::from_module(m)?;

        Ok(Self {
            code: Vec::with_capacity(2048),
            fn_offsets: BTreeMap::new(),
            layout,
            tables,
            call_patches: Vec::new(),
            fn_addr_patches: Vec::new(),
            str_patches: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            jit_mode: false,
            obj_mode: false,
            obj_ext_calls: Vec::new(),
            pinned_strings: Vec::new(),
            jit_str_patches: Vec::new(),
            jit_rt_patches: Vec::new(),
            pinned_memo_tables: Vec::new(),
            memo_fn_count: 0,
            fn_cache_hits: 0,
            cur_fn_used_abs_addr: false,
            new_cache_entries: Vec::new(),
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

    /// `ax_signal_stack` and `ax_stack_watch` of the runtime, for a program without it. Such a
    /// program has no memory but its stack, so the signal means that the stack is full.
    fn emit_stack_watch(&mut self) {
        self.emit(&[
            0x48, 0x81, 0xec, 0x00, 0x00, 0x01, 0x00, // SUB RSP, 64K, the stack of the signal
            0x48, 0x89, 0x24, 0x24, // MOV [RSP], RSP
            0x48, 0xc7, 0x44, 0x24, 0x08, 0, 0, 0, 0, // MOV QWORD [RSP+8], 0, the flags
            0x48, 0xc7, 0x44, 0x24, 0x10, 0x00, 0x00, 0x01, 0x00, // MOV QWORD [RSP+16], 64K
            0x48, 0x89, 0xe7, // MOV RDI, RSP
            0x31, 0xf6, // XOR ESI, ESI
            0xb8, 131, 0, 0, 0, // MOV EAX, 131 (SYS_sigaltstack)
            0x0f, 0x05, // SYSCALL
            0x48, 0x8d, 0x05, // LEA RAX, [RIP + handler]
        ]);
        let handler = self.code.len();
        self.emit_i32(0);
        self.fn_addr_patches
            .push((handler, super::integer::Fault::Depth.label().into()));
        self.emit(&[
            0x48, 0x89, 0x04, 0x24, // MOV [RSP], RAX
            0x48, 0xc7, 0x44, 0x24, 0x08, 0x00, 0x00, 0x00,
            0x0c, // MOV QWORD [RSP+8], SA_ONSTACK | SA_RESTORER
            0x48, 0x89, 0x44, 0x24, 0x10, // MOV [RSP+16], RAX. The kernel demands a restorer.
            0x48, 0xc7, 0x44, 0x24, 0x18, 0, 0, 0, 0, // MOV QWORD [RSP+24], 0, the mask
            0xbf, 11, 0, 0, 0, // MOV EDI, 11 (SIGSEGV)
            0x48, 0x89, 0xe6, // MOV RSI, RSP
            0x31, 0xd2, // XOR EDX, EDX
            0x41, 0xba, 8, 0, 0, 0, // MOV R10D, 8
            0xb8, 13, 0, 0, 0, // MOV EAX, 13 (SYS_rt_sigaction)
            0x0f, 0x05, // SYSCALL
        ]);
    }

    fn emit_start_stub(&mut self, main_kind: ValKind) {
        self.emit(&[0x48, 0x83, 0xe4, 0xf0]);
        self.emit_stack_watch();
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

    fn emit_jit_entry_stub(&mut self, entry: &str) {
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        self.emit(&[0xe8]);
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, entry.to_owned()));
        self.emit(&[0x5d, 0xc3]);
    }

    fn emit_obj_entry_stub(&mut self, main_kind: ValKind, is_unit: bool) {
        // Forward the C entry point's argc/argv before the first call clobbers RDI/RSI.
        self.emit(&[0x55, 0x48, 0x89, 0xe5]); // PUSH RBP; MOV RBP, RSP
        self.emit(&[0xe8]);
        self.obj_ext_calls
            .push((self.code.len(), "axiom_io_set_args".into()));
        self.emit_i32(0);
        self.emit(&[0xe8]); // CALL axiom_main
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, "main".to_string()));
        if !is_unit {
            // Preserve RAX while keeping 16-byte System V stack alignment.
            self.emit(&[0x50, 0x48, 0x83, 0xec, 0x08]); // PUSH RAX; SUB RSP, 8
        }
        self.emit(&[0xe8]); // CALL axiom_program_end
        let end_rel = self.code.len();
        self.emit_i32(0);
        self.obj_ext_calls
            .push((end_rel, "axiom_program_end".into()));
        if !is_unit {
            self.emit(&[0x48, 0x83, 0xc4, 0x08, 0x58]); // ADD RSP, 8; POP RAX
            let sym = match main_kind {
                ValKind::Float => {
                    self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                    "axiom_print_ret_f64"
                }
                ValKind::Signed => {
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    "axiom_print_ret_i64"
                }
                ValKind::Bool => {
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    "axiom_print_ret_bool"
                }
                ValKind::Unsigned => {
                    self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                    "axiom_print_ret_u64"
                }
            };
            self.emit(&[0xe8]); // CALL rel32
            let rel = self.code.len();
            self.emit_i32(0);
            self.obj_ext_calls.push((rel, sym.to_string()));
        }
        self.emit(&[0x31, 0xc0, 0x5d, 0xc3]); // XOR EAX, EAX; POP RBP; RET
    }

    pub(super) fn emit_x86_ext_rt_call(&mut self, callee: &str) -> Result<(), String> {
        if self.obj_mode {
            self.emit(&[0xe8]); // CALL rel32
            let rel = self.code.len();
            self.emit_i32(0);
            self.obj_ext_calls.push((rel, callee.to_string()));
            return Ok(());
        }
        let (addr, _) =
            crate::backend::jit_rt::lookup_jit_runtime_symbol(callee).ok_or_else(|| {
                format!(
                    "`x86_64` JIT does not support runtime symbol `{callee}` — use `axiom build`"
                )
            })?;
        self.emit(&[0x49, 0xbb]); // MOV R11, imm64
        let rt_site = self.code.len();
        self.emit_u64(addr);
        self.jit_rt_patches.push((rt_site, callee.to_string()));
        self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
        Ok(())
    }

    // ========================================================================
    // Unified SSA Function Emission (Fast-Path 3-Op SSA + General Full-SSA)
    // ========================================================================

    fn new_scratch(layout: NativeTypeLayout, tables: Tables, jit_mode: bool) -> Self {
        Self {
            code: Vec::with_capacity(512),
            fn_offsets: BTreeMap::new(),
            layout,
            tables,
            call_patches: Vec::new(),
            fn_addr_patches: Vec::new(),
            str_patches: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            jit_mode,
            obj_mode: false,
            obj_ext_calls: Vec::new(),
            pinned_strings: Vec::new(),
            jit_str_patches: Vec::new(),
            jit_rt_patches: Vec::new(),
            pinned_memo_tables: Vec::new(),
            memo_fn_count: 0,
            fn_cache_hits: 0,
            cur_fn_used_abs_addr: false,
            new_cache_entries: Vec::new(),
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
        }
    }

    fn take_compiled_fn(&mut self, name: String) -> CompiledX86Fn {
        self.fn_offsets.clear();
        CompiledX86Fn {
            name,
            code: std::mem::take(&mut self.code),
            call_patches: std::mem::take(&mut self.call_patches),
            fn_addr_patches: std::mem::take(&mut self.fn_addr_patches),
            str_patches: std::mem::take(&mut self.str_patches),
            pinned_strings: std::mem::take(&mut self.pinned_strings),
            new_cache_entries: std::mem::take(&mut self.new_cache_entries),
            needs_print_u64: std::mem::take(&mut self.needs_print_u64),
            needs_print_i64: std::mem::take(&mut self.needs_print_i64),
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

    fn append_compiled_fn(&mut self, out: CompiledX86Fn) {
        let off = self.code.len();
        self.fn_offsets.insert(out.name, off);
        self.code.extend(out.code);
        self.call_patches
            .extend(out.call_patches.into_iter().map(|(at, c)| (off + at, c)));
        self.fn_addr_patches
            .extend(out.fn_addr_patches.into_iter().map(|(at, c)| (off + at, c)));
        self.str_patches
            .extend(out.str_patches.into_iter().map(|(at, b)| (off + at, b)));
        self.pinned_strings.extend(out.pinned_strings);
        self.new_cache_entries.extend(out.new_cache_entries);
        self.needs_print_u64 |= out.needs_print_u64;
        self.needs_print_i64 |= out.needs_print_i64;
        self.simd_loops_vectorized += out.simd_loops_vectorized;
        self.regalloc_reused_regs += out.regalloc_reused_regs;
        self.stack_spills_avoided += out.stack_spills_avoided;
        self.ssa_direct_fns += out.ssa_direct_fns;
        self.ssa_loops_unrolled += out.ssa_loops_unrolled;
        self.ssa_spills_used += out.ssa_spills_used;
        self.ssa_f64_ops += out.ssa_f64_ops;
        self.ssa_opt_stats.merge_ssa_stats(&out.ssa_opt_stats);
    }

    fn emit_functions(&mut self, input: &FastModule) -> Result<(), String> {
        let (lowering, eligible) = input.functions();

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
            Hit(String, CachedX86FnCode),
            Miss(usize),
            Serial(&'a FnDef, &'a Digest),
        }

        let mut slots: Vec<Slot<'_>> = Vec::with_capacity(eligible.len());
        let mut misses: Vec<(&FnDef, &Digest, usize)> = Vec::new();
        for (f, key) in eligible {
            if f.memo || crate::backend::layout::fn_uses_outlined_workers(f) {
                slots.push(Slot::Serial(f, key));
                continue;
            }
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
            if let Some(hit) = fn_cache::lookup(key, self.jit_mode) {
                slots.push(Slot::Hit(f.name.clone(), hit));
            } else {
                let idx = misses.len();
                misses.push((f, key, param_slots));
                slots.push(Slot::Miss(idx));
            }
        }

        if misses.len() < 16 {
            for slot in slots {
                match slot {
                    Slot::Hit(name, hit) => {
                        let off = self.code.len();
                        self.fn_offsets.insert(name, off);
                        self.append_cached(off, hit);
                    }
                    Slot::Miss(idx) => {
                        let (f, key, _) = misses[idx];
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
        let tables = &self.tables;
        let jit_mode = self.jit_mode;
        let lowering_ref = &lowering;

        let compiled_chunks: Vec<(Vec<CompiledX86Fn>, Option<String>)> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(n_threads);
            for chunk in misses.chunks(chunk_len) {
                let work = move || {
                    let mut scratch =
                        X86Emitter::new_scratch(layout_template.clone(), tables.clone(), jit_mode);
                    let mut out = Vec::with_capacity(chunk.len());
                    for &(f, key, param_slots) in chunk {
                        if let Err(error) =
                            scratch.emit_function_uncached(f, lowering_ref, key, param_slots)
                        {
                            return (out, Some(error));
                        }
                        out.push(scratch.take_compiled_fn(f.name.clone()));
                    }
                    (out, None)
                };
                let thread = crate::parser::pass_thread().spawn_scoped(s, work);
                handles.push(thread.expect("start a codegen thread"));
            }
            handles
                .into_iter()
                .map(|h| h.join().expect("x86_64 parallel codegen worker panicked"))
                .collect()
        });

        let mut compiled_all: Vec<Option<CompiledX86Fn>> = Vec::with_capacity(misses.len());
        let mut failure = None;
        for (chunk, error) in compiled_chunks {
            compiled_all.extend(chunk.into_iter().map(Some));
            failure = failure.or(error);
        }
        if let Some(error) = failure {
            // Never append a partial worker buffer. Completed functions already
            // have independent keys and relocations, even in the failed chunk.
            for mut complete in compiled_all.into_iter().flatten() {
                self.new_cache_entries
                    .append(&mut complete.new_cache_entries);
            }
            return Err(error);
        }

        for slot in slots {
            match slot {
                Slot::Hit(name, hit) => {
                    let off = self.code.len();
                    self.fn_offsets.insert(name, off);
                    self.append_cached(off, hit);
                }
                Slot::Miss(idx) => {
                    let out = compiled_all[idx].take().expect("compiled x86_64 fn");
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

    fn append_cached(&mut self, off: usize, mut hit: CachedX86FnCode) {
        let mut local_pins = Vec::new();
        if relocate_x86_jit_patches(
            &mut hit.bytes,
            &hit.jit_str_patches,
            &hit.jit_rt_patches,
            &mut local_pins,
        )
        .is_none()
        {
            return;
        }
        self.pinned_strings.extend(local_pins);
        self.code.extend(hit.bytes);
        self.call_patches.extend(
            hit.call_patches
                .into_iter()
                .map(|(at, callee)| (off + at, callee)),
        );
        self.str_patches
            .extend(hit.str_patches.into_iter().map(|(at, raw)| (off + at, raw)));
        self.needs_print_u64 |= hit.needs_print_u64;
        self.needs_print_i64 |= hit.needs_print_i64;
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
                    self.type_expr_word_width(&p.ty)
                }
            })
            .sum();

        let off = self.code.len();
        self.fn_offsets.insert(f.name.clone(), off);

        if !f.memo
            && let Some(hit) = fn_cache::lookup(key, self.jit_mode)
        {
            self.append_cached(off, hit);
            return Ok(());
        }

        self.emit_function_uncached(f, lowering, key, param_slots)
    }

    fn emit_function_uncached(
        &mut self,
        f: &FnDef,
        lowering: &SsaLowering,
        key: &Digest,
        param_slots: usize,
    ) -> Result<(), String> {
        let off = self.code.len();

        // Fast-path BEFORE `lower_full`: skip full lowering completely on non-SIMD SSA-Direct fns!
        let mut tried_direct = false;
        if !f.memo
            && !crate::opt::ssa::simd::fn_has_direct_self_call(f)
            && !crate::opt::ssa::simd::fn_may_have_simd_loop(f)
        {
            tried_direct = true;
            if let Some(mut ssa_fn) = lowering.for_codegen(f) {
                crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut ssa_fn);
                crate::opt::egraph::record_ssa_fn_stats(&mut self.ssa_opt_stats, &ssa_fn);
                let ssa_code_opt = if self.obj_mode {
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_obj(&ssa_fn)
                } else {
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_with_rt(
                        &ssa_fn,
                        self.jit_mode,
                    )
                };
                if let Some(ssa_code) = ssa_code_opt {
                    let uses_rt = ssa_code.uses_jit_rt || !ssa_code.ext_call_patches.is_empty();
                    self.code.extend_from_slice(&ssa_code.bytes);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((off + *rel, callee.clone()));
                    }
                    for (rel, sym) in &ssa_code.ext_call_patches {
                        self.obj_ext_calls.push((off + *rel, sym.clone()));
                    }
                    self.ssa_direct_fns += 1;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.simd_loops_vectorized += ssa_code.loops_vectorized;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    if !uses_rt {
                        let entry = CachedX86FnCode {
                            bytes: ssa_code.bytes,
                            call_patches: ssa_code.call_patches,
                            str_patches: Vec::new(),
                            jit_str_patches: Vec::new(),
                            jit_rt_patches: Vec::new(),
                            needs_print_u64: false,
                            needs_print_i64: false,
                            simd_loops: ssa_code.loops_vectorized as u32,
                            regalloc_reused: ssa_code.reused_regs as u32,
                            spills_avoided: ssa_code.spills_avoided as u32,
                            ssa_direct: true,
                            ssa_loops_unrolled: ssa_code.loops_unrolled as u32,
                            ssa_spills_used: ssa_code.spills_used as u32,
                            ssa_f64_ops: ssa_code.f64_ops as u32,
                        };
                        self.new_cache_entries
                            .push((*key, Mode::of(self.jit_mode), entry));
                    }
                    return Ok(());
                }
            }
        }

        let (mut full_ssa, mut extra_workers, fused) =
            lowering.lower_full_fast(f, &mut self.par_counter)?;
        crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut full_ssa);
        for w in &mut extra_workers {
            crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(w);
        }
        let mut simd_loops = detect_ssa_simd_loops(&full_ssa, self.jit_mode || self.obj_mode);

        // Fast-path: 3-Operand Register-Allocated SSA x86_64 Codegen (4x Unroll + CMOV + Inline AxVec)
        if (fused || !tried_direct)
            && !f.memo
            && !ssa_is_self_recursive(&full_ssa)
            && simd_loops.is_empty()
            && extra_workers.is_empty()
        {
            // Re-lowering the AST loses reductions proved only in full SSA.
            let alternate = if fused {
                None
            } else {
                lowering.for_codegen(f).map(|mut s| {
                    crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut s);
                    s
                })
            };
            if let Some(ssa_fn) = alternate.as_ref().or(fused.then_some(&full_ssa)) {
                crate::opt::egraph::record_ssa_fn_stats(&mut self.ssa_opt_stats, ssa_fn);
                let ssa_code_opt = if self.obj_mode {
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_obj(ssa_fn)
                } else {
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_with_rt(
                        ssa_fn,
                        self.jit_mode,
                    )
                };
                if let Some(ssa_code) = ssa_code_opt {
                    let uses_rt = ssa_code.uses_jit_rt || !ssa_code.ext_call_patches.is_empty();
                    self.code.extend_from_slice(&ssa_code.bytes);
                    for (rel, callee) in &ssa_code.call_patches {
                        self.call_patches.push((off + *rel, callee.clone()));
                    }
                    for (rel, sym) in &ssa_code.ext_call_patches {
                        self.obj_ext_calls.push((off + *rel, sym.clone()));
                    }
                    self.ssa_direct_fns += 1;
                    self.ssa_loops_unrolled += ssa_code.loops_unrolled;
                    self.simd_loops_vectorized += ssa_code.loops_vectorized;
                    self.ssa_spills_used += ssa_code.spills_used;
                    self.ssa_f64_ops += ssa_code.f64_ops;
                    self.regalloc_reused_regs += ssa_code.reused_regs;
                    self.stack_spills_avoided += ssa_code.spills_avoided;
                    if !uses_rt {
                        let entry = CachedX86FnCode {
                            bytes: ssa_code.bytes,
                            call_patches: ssa_code.call_patches,
                            str_patches: Vec::new(),
                            jit_str_patches: Vec::new(),
                            jit_rt_patches: Vec::new(),
                            needs_print_u64: false,
                            needs_print_i64: false,
                            simd_loops: ssa_code.loops_vectorized as u32,
                            regalloc_reused: ssa_code.reused_regs as u32,
                            spills_avoided: ssa_code.spills_avoided as u32,
                            ssa_direct: true,
                            ssa_loops_unrolled: ssa_code.loops_unrolled as u32,
                            ssa_spills_used: ssa_code.spills_used as u32,
                            ssa_f64_ops: ssa_code.f64_ops as u32,
                        };
                        self.new_cache_entries
                            .push((*key, Mode::of(self.jit_mode), entry));
                    }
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
            let table = vec![0u64; 4096 * 2].into_boxed_slice();
            let ptr = table.as_ptr() as usize as u64;
            self.pinned_memo_tables.push(table);
            self.memo_fn_count += 1;
            Some(ptr)
        } else {
            None
        };

        let call_start = self.call_patches.len();
        let fn_addr_start = self.fn_addr_patches.len();
        let str_start = self.str_patches.len();
        let jit_str_start = self.jit_str_patches.len();
        let jit_rt_start = self.jit_rt_patches.len();
        let simd_start = self.simd_loops_vectorized;
        let reg_start = self.regalloc_reused_regs;
        let spill_start = self.stack_spills_avoided;
        let f64_start = self.ssa_f64_ops;
        let prev_u64 = self.needs_print_u64;
        let prev_i64 = self.needs_print_i64;
        self.needs_print_u64 = false;
        self.needs_print_i64 = false;
        self.cur_fn_used_abs_addr = memo_ptr.is_some();

        // Object mode uses the runtime-enabled matcher for Direct selection only.
        // Its additional patterns all require VecGet/VecSet, which PureCompute
        // rejects. Filtering leaves exactly the non-JIT matches.
        if self.obj_mode && !self.jit_mode {
            simd_loops.retain(|_, sl| matches!(sl.kind, SsaSimdKind::PureCompute { .. }));
        }
        self.emit_full_ssa_with_simd(&full_ssa, memo_ptr, &simd_loops)?;

        let fn_u64 = self.needs_print_u64;
        let fn_i64 = self.needs_print_i64;
        self.needs_print_u64 |= prev_u64;
        self.needs_print_i64 |= prev_i64;

        if !self.cur_fn_used_abs_addr
            && extra_workers.is_empty()
            && self.fn_addr_patches.len() == fn_addr_start
        {
            let entry = CachedX86FnCode {
                bytes: self.code[off..].to_vec(),
                call_patches: self.call_patches[call_start..]
                    .iter()
                    .map(|(at, c)| (*at - off, c.clone()))
                    .collect(),
                str_patches: self.str_patches[str_start..]
                    .iter()
                    .map(|(at, raw)| (*at - off, raw.clone()))
                    .collect(),
                jit_str_patches: self.jit_str_patches[jit_str_start..]
                    .iter()
                    .map(|(at, raw)| (*at - off, raw.clone()))
                    .collect(),
                jit_rt_patches: self.jit_rt_patches[jit_rt_start..]
                    .iter()
                    .map(|(at, c)| (*at - off, c.clone()))
                    .collect(),
                needs_print_u64: fn_u64,
                needs_print_i64: fn_i64,
                simd_loops: (self.simd_loops_vectorized - simd_start) as u32,
                regalloc_reused: (self.regalloc_reused_regs - reg_start) as u32,
                spills_avoided: (self.stack_spills_avoided - spill_start) as u32,
                ssa_direct: true,
                ssa_loops_unrolled: 0,
                ssa_spills_used: 0,
                ssa_f64_ops: (self.ssa_f64_ops - f64_start) as u32,
            };
            self.new_cache_entries
                .push((*key, Mode::of(self.jit_mode), entry));
        }

        for w in &extra_workers {
            self.fn_offsets.insert(w.name.clone(), self.code.len());
            self.emit_full_ssa_fn(w, None)?;
        }
        Ok(())
    }

    fn finalize(&mut self) -> Result<(), String> {
        for fault in super::integer::Fault::ALL {
            if !self
                .call_patches
                .iter()
                .chain(&self.fn_addr_patches)
                .any(|(_, name)| name == fault.label())
            {
                continue;
            }
            self.fn_offsets
                .insert(fault.label().into(), self.code.len());
            if self.jit_mode {
                super::codegen_ssa_x86_64::jit_fault_stub(&mut self.code, fault);
            } else if self.obj_mode {
                self.emit(&[0x48, 0x83, 0xe4, 0xf0, 0xbf, fault as u8, 0, 0, 0]);
                self.emit_x86_ext_rt_call("axiom_fault")?;
            } else {
                self.emit_write_literal(fault.message());
                let status = fault.exit_code();
                self.emit(&[0xb8, 60, 0, 0, 0, 0xbf, status, 0, 0, 0, 0x0f, 0x05]);
            }
        }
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
    emit_direct(&FastModule::direct(module), out_bin)
}

pub(crate) fn emit_direct(
    input: &FastModule,
    out_bin: &Path,
) -> Result<X86FastBuildResult, String> {
    let t0 = input.started;
    let m = &input.module;
    let mut opt_stats = input.stats.clone();

    let mut emitter = X86Emitter::new(m)?;
    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`x86_64-fast` requires a `fn main()` entry point".to_string())?;
    let main_kind = ValKind::from_type(super::shown_result(main_fn)?);

    if matches!(main_kind, ValKind::Float | ValKind::Bool) {
        return Err("printing an f64 or bool result requires the linked x86-64 runtime".into());
    }
    emitter.emit_start_stub(main_kind);
    emitter.emit_functions(input).inspect_err(|_| {
        // A runtime-dependent sibling can force linked emission. Preserve
        // finished SSA leaves under the direct backend's existing cache rules.
        emitter
            .new_cache_entries
            .retain(|(_, _, entry)| entry.ssa_direct);
        fn_cache::store(&emitter.new_cache_entries);
    })?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    let code_end_bytes = emitter.code.len();
    let elf = emitter.package_elf64()?;
    let fn_pc_ranges = compute_x86_elf64_pc_ranges(&emitter.fn_offsets, code_end_bytes, 0x40_0078);
    crate::backend::native_obj::publish(out_bin, &elf)?;
    Ok(X86FastBuildResult {
        bin_path: out_bin.to_path_buf(),
        code_bytes: emitter.code.len(),
        elf_bytes: elf.len(),
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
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

pub type X86ObjOutput = (Vec<u8>, Vec<(usize, String)>, OptStats, usize, usize);

/// Compile ANY full-runtime Axiom module into a relocatable Linux x86_64 ELF64 `.o` object
/// (ZERO LLVM passes!) ready for linking against `libaxiom_rt.a`.
pub fn compile_to_x86_64_obj_bytes(module: &Module) -> Result<X86ObjOutput, String> {
    let (obj, emitter, opt_stats, _) = emit_object(module)?;
    Ok((
        obj,
        emitter.obj_ext_calls,
        opt_stats,
        emitter.code.len(),
        emitter.simd_loops_vectorized,
    ))
}

fn emit_object(module: &Module) -> Result<(Vec<u8>, X86Emitter, OptStats, usize), String> {
    emit_prepared_object(&FastModule::object(module))
}

fn emit_prepared_object(
    input: &FastModule,
) -> Result<(Vec<u8>, X86Emitter, OptStats, usize), String> {
    let m = &input.module;
    let mut opt_stats = input.stats.clone();
    let mut emitter = X86Emitter::new(m)?;
    emitter.obj_mode = true;

    let main_fn = m
        .items
        .iter()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .ok_or_else(|| "`x86_64-fast` backend requires a `fn main()` entry point".to_string())?;
    let main_kind = ValKind::from_type(super::shown_result(main_fn)?);
    let is_unit = main_fn.ret_ty == TypeExpr::Unit;

    emitter.emit_obj_entry_stub(main_kind, is_unit);
    emitter.emit_functions(input)?;
    if emitter.memo_fn_count > 0 {
        return Err("`@memo` in `--fast` linked mode requires default LLVM build".into());
    }
    // Finalization adds fault handlers, print stubs and pooled strings.
    let functions_end = emitter.code.len();
    emitter.finalize()?;
    opt_stats.merge_ssa_stats(&emitter.ssa_opt_stats);

    let obj = crate::backend::native_obj::emit_x86_64_elf_object(
        &emitter.code,
        "main",
        &emitter.obj_ext_calls,
    );
    Ok((obj, emitter, opt_stats, functions_end))
}

/// Compile ANY full-runtime Axiom module directly to a relocatable x86_64 ELF64 `.o` (ZERO LLVM!)
/// and link against the embedded runtime.
pub fn compile_to_x86_64_fast_linked(
    module: &Module,
    out_bin: &Path,
) -> Result<X86FastBuildResult, String> {
    emit_linked(&FastModule::object(module), out_bin, &[])
}

pub(crate) fn emit_linked(
    input: &FastModule,
    out_bin: &Path,
    inputs: &[std::ffi::OsString],
) -> Result<X86FastBuildResult, String> {
    let t0 = input.started;
    let (obj, emitter, opt_stats, functions_end) = emit_prepared_object(input)?;
    let (elf_bytes, base) =
        crate::backend::native_obj::link_with_inputs(&obj, out_bin, inputs, false)?;
    let code_bytes = emitter.code.len();
    let fn_pc_ranges = compute_x86_elf64_pc_ranges(&emitter.fn_offsets, functions_end, base);
    Ok(X86FastBuildResult {
        bin_path: out_bin.to_path_buf(),
        code_bytes,
        elf_bytes,
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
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

fn compute_x86_elf64_pc_ranges(
    fn_offsets: &BTreeMap<String, usize>,
    code_end_bytes: usize,
    text_base: u64,
) -> Vec<(String, u64, u64)> {
    let mut ordered: Vec<(&String, usize)> = fn_offsets
        .iter()
        .filter_map(|(name, &offset)| (offset < code_end_bytes).then_some((name, offset)))
        .collect();
    ordered.sort_by_key(|(_, off)| *off);
    let mut out = Vec::with_capacity(ordered.len());
    for (idx, (name, start_b)) in ordered.iter().enumerate() {
        let end_b = ordered
            .get(idx + 1)
            .map(|(_, next_b)| *next_b)
            .unwrap_or(code_end_bytes)
            .max(*start_b + 1);
        out.push((
            (*name).clone(),
            text_base + (*start_b as u64),
            text_base + (end_b as u64),
        ));
    }
    out
}

pub(crate) struct SingleX86JitFn {
    pub bytes: Vec<u8>,
    pub call_patches: Vec<(usize, String)>,
    pub loops_unrolled: usize,
    pub pinned_strings: Vec<std::ffi::CString>,
}

fn relocate_x86_jit_patches(
    bytes: &mut [u8],
    jit_str_patches: &[(usize, Vec<u8>)],
    jit_rt_patches: &[(usize, String)],
    pinned_strings: &mut Vec<std::ffi::CString>,
) -> Option<()> {
    for (site, raw) in jit_str_patches {
        if *site + 8 > bytes.len() {
            return None;
        }
        let cs = std::ffi::CString::new(raw.as_slice()).ok()?;
        let ptr = cs.as_ptr() as usize as u64;
        bytes[*site..*site + 8].copy_from_slice(&ptr.to_le_bytes());
        pinned_strings.push(cs);
    }
    for (site, callee) in jit_rt_patches {
        if *site + 8 > bytes.len() {
            return None;
        }
        let (addr, _) = crate::backend::jit_rt::lookup_jit_runtime_symbol(callee)?;
        bytes[*site..*site + 8].copy_from_slice(&addr.to_le_bytes());
    }
    Some(())
}

/// Compile one function in isolation for in-process `IncrementalJitEngine` caching & parallel
/// builds. Checks the warm disk `fn_cache` first (including relocatable Full-SSA JIT functions),
/// then compiles via SSA-Direct / Full-SSA and persists cacheable results to disk on miss.
pub(crate) fn compile_single_fn_x86_64_jit(
    module: &Module,
    lowering: &SsaLowering,
    f: &FnDef,
    key: &Digest,
) -> Result<Option<SingleX86JitFn>, String> {
    if f.memo {
        return Ok(None);
    }
    if let Some(mut hit) = fn_cache::lookup(key, true)
        && hit.str_patches.is_empty()
        && !hit.needs_print_u64
        && !hit.needs_print_i64
    {
        let mut pinned_strings = Vec::new();
        if relocate_x86_jit_patches(
            &mut hit.bytes,
            &hit.jit_str_patches,
            &hit.jit_rt_patches,
            &mut pinned_strings,
        )
        .is_some()
        {
            return Ok(Some(SingleX86JitFn {
                bytes: hit.bytes,
                call_patches: hit.call_patches,
                loops_unrolled: hit.ssa_loops_unrolled as usize,
                pinned_strings,
            }));
        }
    }
    if let Some(mut ssa_fn) = lowering.for_codegen(f) {
        crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut ssa_fn);
        if let Some(c) = crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64(&ssa_fn) {
            let entry = CachedX86FnCode {
                bytes: c.bytes.clone(),
                call_patches: c.call_patches.clone(),
                str_patches: Vec::new(),
                jit_str_patches: Vec::new(),
                jit_rt_patches: Vec::new(),
                needs_print_u64: false,
                needs_print_i64: false,
                simd_loops: 0,
                regalloc_reused: c.reused_regs as u32,
                spills_avoided: c.spills_avoided as u32,
                ssa_direct: true,
                ssa_loops_unrolled: c.loops_unrolled as u32,
                ssa_spills_used: c.spills_used as u32,
                ssa_f64_ops: c.f64_ops as u32,
            };
            fn_cache::store(&[(*key, Mode::Jit, entry)]);
            return Ok(Some(SingleX86JitFn {
                bytes: c.bytes,
                call_patches: c.call_patches,
                loops_unrolled: c.loops_unrolled,
                pinned_strings: Vec::new(),
            }));
        }
    }
    let mut par_counter = 0usize;
    let (mut full_ssa, extra_workers, _) = lowering.lower_full_fast(f, &mut par_counter)?;
    if !extra_workers.is_empty() {
        return Ok(None);
    }
    crate::backend::strbuf_borrow::rewrite_borrowed_strbuf_as_str(&mut full_ssa);
    let mut emitter = X86Emitter::new(module)?;
    emitter.jit_mode = true;
    emitter.emit_full_ssa_fn(&full_ssa, None)?;
    if !emitter.str_patches.is_empty()
        || !emitter.fn_addr_patches.is_empty()
        || emitter.needs_print_u64
        || emitter.needs_print_i64
    {
        return Ok(None);
    }
    if !emitter.cur_fn_used_abs_addr {
        let entry = CachedX86FnCode {
            bytes: emitter.code.clone(),
            call_patches: emitter.call_patches.clone(),
            str_patches: Vec::new(),
            jit_str_patches: emitter.jit_str_patches.clone(),
            jit_rt_patches: emitter.jit_rt_patches.clone(),
            needs_print_u64: false,
            needs_print_i64: false,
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
    Ok(Some(SingleX86JitFn {
        bytes: emitter.code,
        call_patches: emitter.call_patches,
        loops_unrolled: emitter.ssa_loops_unrolled,
        pinned_strings: emitter.pinned_strings,
    }))
}

/// Compile an Axiom module into raw System V AMD64 machine bytes ready for zero-disk `mmap` JIT.
pub fn compile_to_x86_64_jit_bytes(module: &Module) -> Result<X86JitCompiled, String> {
    compile_x86_64_jit_entry(Cow::Borrowed(module), "main")
}

fn compile_x86_64_jit_entry(
    module: Cow<'_, Module>,
    entry: &str,
) -> Result<X86JitCompiled, String> {
    let input = FastModule::for_native(module);
    let t0 = input.started;
    let m = &input.module;
    let mut opt_stats = input.stats.clone();

    let mut emitter = X86Emitter::new(m)?;
    emitter.jit_mode = true;
    let main_kind_tag = super::jit_entry_kind(m, entry)?;

    emitter.emit_jit_entry_stub(entry);
    emitter.emit_functions(&input)?;
    emitter
        .tables
        .check_jit_handlers(m, &emitter.fn_addr_patches)?;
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

/// Zero-Disk In-Process Linux x86_64 `mmap(RWX)` JIT compilation & execution!
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn jit_run_x86_64(module: &Module) -> Result<Arm64JitResult, JitError> {
    jit_run_x86_64_entry(Cow::Borrowed(module), "main")
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn jit_run_x86_64_entry(module: Cow<'_, Module>, entry: &str) -> Result<Arm64JitResult, JitError> {
    use crate::codegen_arm64::JitValue;
    use std::ffi::c_void;

    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x02;
    const MAP_ANONYMOUS: i32 = 0x20;

    unsafe extern "C" {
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

    let t_total = std::time::Instant::now();
    let compiled = compile_x86_64_jit_entry(module, entry)?;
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

    let raw_ret;
    let exec_ns: u128;
    unsafe {
        std::ptr::copy_nonoverlapping(
            compiled.bytes.as_ptr(),
            ptr as *mut u8,
            compiled.bytes.len(),
        );
        let t_exec = std::time::Instant::now();
        raw_ret = crate::backend::jit_rt::run_code(ptr);
        exec_ns = t_exec.elapsed().as_nanos();
        munmap(ptr, map_sz);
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
        insn_count: compiled.bytes.len(),
        compile_us: compiled.compile_us,
        exec_ns,
        total_us: t_total.elapsed().as_micros(),
        opt_stats: compiled.opt_stats,
        memo_fn_count: compiled.memo_fn_count,
        inlined_calls: 0,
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

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn jit_run_x86_64(module: &Module) -> Result<Arm64JitResult, JitError> {
    let _compiled = compile_to_x86_64_jit_bytes(module)?;
    Err("in-process Linux x86_64 mmap JIT requires x86_64-unknown-linux-gnu".into())
}

/// Platform-dispatching native zero-disk JIT (`MAP_JIT` on Apple Silicon, `mmap(RWX)` on Linux x86_64)!
pub fn jit_run_native(module: &Module) -> Result<Arm64JitResult, JitError> {
    jit_run_native_entry(module, "main")
}

/// Bind the JIT stub to a named entry without rewriting calls or cached function bodies.
pub fn jit_run_native_entry(module: &Module, entry: &str) -> Result<Arm64JitResult, JitError> {
    jit_run_native_input(Cow::Borrowed(module), entry)
}

/// A one-shot CLI invocation can transfer its checked AST directly to
/// specialization. Library callers can keep their original module.
pub(crate) fn jit_run_native_input(
    module: Cow<'_, Module>,
    entry: &str,
) -> Result<Arm64JitResult, JitError> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        crate::codegen_arm64::jit_run_arm64_entry(module, entry)
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        jit_run_x86_64_entry(module, entry)
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        let _ = (module, entry);
        Err("in-process native JIT requires Apple Silicon macOS or Linux x86_64".into())
    }
}

#[cfg(test)]
mod runtime_tests;
